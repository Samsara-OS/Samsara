/* SPDX-License-Identifier: Zlib
 * Copyright (C) 2026 Harsh Nikarsa
 *
 * Read the pointing device's event stream and print what arrives.
 *
 * This is the reachable-path test for the PS/2 mouse driver, and it is a test of
 * two things at once that are easy to confuse:
 *
 *   * that the driver decoded packets, and
 *   * that what it decoded can be got at from user space.
 *
 * A driver can be entirely correct and still be unreachable -- the node never
 * registered, or it registered under a name nothing opens, or the events queue
 * up in a place only the kernel reads. None of that shows up in a driver log
 * line saying the device came up. So this program does what any program would:
 * it opens `/dev/mouse0` and `/dev/input/event0` and reads.
 *
 * Both are read, and deliberately. `/dev/mouse0` is the driver's own framing and
 * `/dev/input/event0` is evdev's; they are fed from the same queue, so agreement
 * between them is evidence that the translation is faithful, and a disagreement
 * names which of the two is wrong.
 *
 * The two are read from separate processes rather than one reading both, because
 * the queue is drained by whoever reads first. One reader takes everything, and
 * the other then correctly reports nothing -- which looks exactly like a broken
 * driver and is the most misleading result this program could produce.
 *
 * Exit status is the number of events seen, truncated to a byte, so a caller can
 * tell "opened and got nothing" from "never opened".
 */

#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <pthread.h>
#include <sys/select.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

/* `/dev/mouse0` record, as kernel/src/devices/mouse.rs defines it. */
#define MOUSE_RECORD_LEN 6

/* `struct input_event`, as linux/input-event-codes.h and
 * linux/input.h define it: timeval, type, code, value. */
#define INPUT_EVENT_SIZE 24

#define EV_SYN 0x00
#define EV_KEY 0x01
#define EV_REL 0x02

static void nap(int ms) {
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (long)(ms % 1000) * 1000000L;
    nanosleep(&ts, NULL);
}

/* What was seen, counted rather than printed one event at a time.
 *
 * A stream of one line per event is unreadable here. The console mirrors and
 * interleaves what is written to it, so a few thousand lines come back spliced
 * and a reader cannot tell a real value from two lines run together -- which is
 * how a test that is passing produces output that looks like it is failing. One
 * summary line is a single write and arrives whole.
 */
struct tally {
    int reads;
    int moves;
    int wheel;
    int press[5];   /* left, right, middle, side, extra */
    int release[5];
    int bad;
};

static void tally_evdev(struct tally* t, const unsigned char* e) {
    uint16_t type = (uint16_t)(e[8] | (e[9] << 8));
    uint16_t code = (uint16_t)(e[10] | (e[11] << 8));
    int32_t value = (int32_t)((uint32_t)e[12] | ((uint32_t)e[13] << 8) |
                              ((uint32_t)e[14] << 16) | ((uint32_t)e[15] << 24));
    if (type == EV_SYN) {
        return;
    }
    if (type == EV_REL) {
        if (code == 0x00 || code == 0x01) {
            if (value != 0) t->moves++;
        } else if (code == 0x08) {
            t->wheel++;
        }
        return;
    }
    if (type != EV_KEY) {
        return;
    }
    int slot = -1;
    switch (code) {
        case 0x110: slot = 0; break;
        case 0x111: slot = 1; break;
        case 0x112: slot = 2; break;
        case 0x113: slot = 3; break;
        case 0x114: slot = 4; break;
        default: return;
    }
    if (value) t->press[slot]++; else t->release[slot]++;
}

static void report(const char* what, struct tally* t) {
    printf("mousetest: %s reads=%d moves=%d wheel=%d "
           "left=%d/%d right=%d/%d middle=%d/%d side=%d/%d extra=%d/%d\n",
           what, t->reads, t->moves, t->wheel,
           t->press[0], t->release[0], t->press[1], t->release[1],
           t->press[2], t->release[2], t->press[3], t->release[3],
           t->press[4], t->release[4]);
}

static const char* rel_name(uint16_t code) {
    switch (code) {
        case 0x00: return "X";
        case 0x01: return "Y";
        case 0x08: return "WHEEL";
        default: return NULL;
    }
}

static const char* btn_name(uint16_t code) {
    switch (code) {
        case 0x110: return "LEFT";
        case 0x111: return "RIGHT";
        case 0x112: return "MIDDLE";
        case 0x113: return "SIDE";
        case 0x114: return "EXTRA";
        default: return NULL;
    }
}

/* Read `/dev/mouse0` for a while and print each record.
 *
 * The record is printed as the driver writes it rather than re-derived, because
 * the question here is what the driver produced, not whether this program can
 * turn it into something prettier.
 */
static int read_native(const char* path, int seconds) {
    int fd = open(path, O_RDONLY);
    if (fd < 0) {
        printf("mousetest: %s: %s\n", path, strerror(errno));
        return -1;
    }
    printf("mousetest: opened %s\n", path);

    unsigned char buf[256];
    struct tally t;
    memset(&t, 0, sizeof(t));
    for (int i = 0; i < seconds * 20; i++) {
        ssize_t n = read(fd, buf, sizeof(buf));
        if (n <= 0) {
            nap(50);
            continue;
        }
        t.reads++;
        for (ssize_t off = 0; off + MOUSE_RECORD_LEN <= n; off += MOUSE_RECORD_LEN) {
            const unsigned char* r = buf + off;
            int16_t dx = (int16_t)((uint16_t)r[2] | ((uint16_t)r[3] << 8));
            int16_t dy = (int16_t)((uint16_t)r[4] | ((uint16_t)r[5] << 8));
            int8_t wheel = (int8_t)r[1];
            if (dx || dy) t.moves++;
            if (wheel) t.wheel++;
            for (int b = 0; b < 5; b++) {
                if (r[0] & (1u << b)) t.press[b]++; else t.release[b]++;
            }
        }
    }
    close(fd);
    report("native", &t);
    return t.moves + t.wheel;
}

/* Read `/dev/input/event0` and print decoded evdev events. */
static int read_evdev(const char* path, int seconds) {
    int fd = open(path, O_RDONLY);
    if (fd < 0) {
        printf("mousetest: %s: %s\n", path, strerror(errno));
        return -1;
    }
    printf("mousetest: opened %s\n", path);

    unsigned char buf[512];
    struct tally t;
    memset(&t, 0, sizeof(t));
    for (int i = 0; i < seconds * 20; i++) {
        ssize_t n = read(fd, buf, sizeof(buf));
        if (n <= 0) {
            nap(50);
            continue;
        }
        t.reads++;
        for (ssize_t off = 0; off + INPUT_EVENT_SIZE <= n; off += INPUT_EVENT_SIZE) {
            tally_evdev(&t, buf + off);
        }
    }
    close(fd);
    report("evdev", &t);
    return t.moves + t.wheel;
}

/* Can the node be opened the way a program that drives it opens it?
 *
 * The display server's evdev driver opens with `O_RDWR` even though it only
 * ever reads, because that is what the driver it was written for does. If the
 * node is not writable then that open fails, the driver gives up quietly -- it
 * returns an error code and says nothing -- and the pointer simply never moves.
 * That failure has no message anywhere, so a check for it is its own evidence.
 */
static void check_open_modes(void) {
    struct {
        int flags;
        const char *name;
    } modes[] = {
        { O_RDONLY, "O_RDONLY" },
        { O_WRONLY, "O_WRONLY" },
        { O_RDWR, "O_RDWR" },
    };
    for (unsigned i = 0; i < sizeof(modes) / sizeof(modes[0]); i++) {
        int fd = open("/dev/input/event0", modes[i].flags);
        if (fd < 0) {
            printf("mousetest: open %s: %s\n", modes[i].name, strerror(errno));
        } else {
            close(fd);
        }
    }
    printf("mousetest: open modes checked\n");
}

/* Does `select` say the node is readable?
 *
 * The display server does not use `poll`: its fd layer maps everything onto
 * `select`, so a program that can `poll` a device and a server that cannot
 * `select` it are looking at two different code paths in the kernel. This one
 * opens the node and waits on it the way the server does.
 */
static void check_select(void) {
    int fd = open("/dev/input/event0", O_RDONLY);
    if (fd < 0) {
        printf("mousetest: select: open failed: %s\n", strerror(errno));
        return;
    }
    for (int round = 0; round < 10; round++) {
        fd_set rfds;
        struct timeval tv;
        FD_ZERO(&rfds);
        FD_SET(fd, &rfds);
        tv.tv_sec = 1;
        tv.tv_usec = 0;
        errno = 0;
        int r = select(fd + 1, &rfds, NULL, NULL, &tv);
        if (r > 0) {
            char buf[64];
            ssize_t n = read(fd, buf, sizeof(buf));
            printf("mousetest: select fired, read %d bytes\n", (int)n);
            if (n > 0) return;
        } else if (r == 0) {
            printf("mousetest: select timed out (round %d)\n", round);
        } else {
            printf("mousetest: select failed: %s\n", strerror(errno));
            return;
        }
    }
    printf("mousetest: select never fired\n");
    close(fd);
}

/* Does a blocking `select` on a pipe wake when another task writes to it?
 *
 * The display server's threaded input works like this: its own thread sits in
 * `select` on a pipe that the main thread writes a byte to whenever an input
 * device changes. That is the only way a newly opened device reaches the thread
 * that reads it, so if a `select` on a pipe cannot be woken this way, the input
 * device is opened, registered, and then never read -- with nothing anywhere
 * saying so.
 *
 * Written with a second *process* rather than a thread, because a thread on this
 * system is not a thing the point of this test is, and the wake path is the
 * same either way: a task parked in `select` has to be made runnable by the
 * task that writes.
 */
static void check_pipe_wake(void) {
    int fds[2];
    if (pipe(fds) < 0) {
        printf("mousetest: pipe: %s\n", strerror(errno));
        return;
    }
    pid_t pid = fork();
    if (pid == 0) {
        close(fds[0]);
        /* Out of the way of the parent's own test window. */
        struct timespec d = {3, 0};
        nanosleep(&d, NULL);
        char b = 1;
        ssize_t n = write(fds[1], &b, 1);
        _exit(n == 1 ? 0 : 1);
    }
    close(fds[1]);

    fd_set rfds;
    struct timeval tv;
    FD_ZERO(&rfds);
    FD_SET(fds[0], &rfds);
    tv.tv_sec = 8;
    tv.tv_usec = 0;
    errno = 0;
    int r = select(fds[0] + 1, &rfds, NULL, NULL, &tv);
    if (r > 0) {
        char b;
        ssize_t n = read(fds[0], &b, 1);
        printf("mousetest: pipe select woke, read %d\n", (int)n);
    } else if (r == 0) {
        printf("mousetest: pipe select did NOT wake\n");
    } else {
        printf("mousetest: pipe select failed: %s\n", strerror(errno));
    }
    close(fds[0]);
    int st = 0;
    waitpid(pid, &st, 0);
}

static void say(const char* m);

/* Can a thread be created at all?
 *
 * The display server reads its input devices on a *second thread*. If a thread
 * cannot be created, the device is opened, registered with a reader nobody is
 * running, and then never read -- with no message anywhere, because from the
 * server's point of view nothing failed. So this asks the question directly
 * rather than inferring it.
 */
static volatile int thread_ran;
static volatile int thread_value;
static long thread_arg;

static void* thread_pipe_body(void* arg) {
    (void)arg;
    /* The descriptor number was handed over by value, by a task that never
     * called `write` itself. */
    ssize_t n = write((int)thread_arg, "x", 1);
    (void)n;
    return NULL;
}

/* Does work that a compiler will align on the stack.
 *
 * A thread that starts on a stack whose alignment is off by eight does not
 * fail here: it fails some distance later, in whichever function happens to
 * store sixteen bytes at a time, and the report names that function rather
 * than the stack. So the thread does the work itself, and the failure lands
 * next to its cause. */
static void* thread_body(void* arg) {
    (void)arg;
    char buf[64];
    for (int i = 0; i < 8; i++) {
        snprintf(buf, sizeof(buf), "thread %d %s", i, "0123456789abcdef");
    }
    thread_value = (int) strlen(buf);
    thread_ran = 1;
    return NULL;
}

static void say(const char* m) {
    /* Written straight to the descriptor rather than through stdio.
     *
     * The question this asks is whether a call returns at all, and a call that
     * does not return is exactly when a buffered line is least likely to appear:
     * the buffer is flushed at exit, and there is no exit. */
    ssize_t n = write(1, m, strlen(m));
    (void) n;
}

static void check_thread(void) {
    pthread_t t;
    say("mousetest: about to create a thread\n");
    errno = 0;
    int r = pthread_create(&t, NULL, thread_body, NULL);
    say("mousetest: pthread_create returned\n");
    if (r != 0) {
        char b[80];
        int n = snprintf(b, sizeof(b), "mousetest: pthread_create failed %d errno %d\n", r, errno);
        ssize_t w = write(1, b, (size_t)n);
        (void) w;
        return;
    }
    /* Does the thread see the descriptors its creator opened?
     *
     * A thread that shares memory but not descriptors is a working-looking
     * thread that cannot use anything the program it belongs to has open -- and
     * it fails on the *second* thing it tries, so it is worth asking directly.
     * The pipe is made here; the thread writes down it using the number here
     * gives it. */
    int fds[2];
    if (pipe(fds) == 0) {
        thread_arg = (long)fds[1];
        pthread_create(&t, NULL, thread_pipe_body, NULL);
        pthread_join(t, NULL);
        char got = 0;
        ssize_t n = read(fds[0], &got, 1);
        char b[96];
        int k = snprintf(b, sizeof(b), "mousetest: shared descriptors %s\n",
                         (n == 1 && got == 'x') ? "yes" : "no");
        ssize_t w = write(1, b, (size_t)k);
        (void) w;
        close(fds[0]);
        close(fds[1]);
    } else {
        say("mousetest: pipe for the descriptor test failed\n");
    }

    pthread_join(t, NULL);
    char b[80];
    int n = snprintf(b, sizeof(b), "mousetest: thread ran, value %d\n", thread_value);
    ssize_t w = write(1, b, (size_t)n);
    (void) w;
}

int main(int argc, char** argv) {
    /* Which stream to read. Both by default, native first, in two processes. */
    const char* which = argc > 1 ? argv[1] : "both";
    int seconds = argc > 2 ? atoi(argv[2]) : 15;

    // Deliberately *not* `check_select` on the input node.
    //
    // Selecting the node and reading it takes events away from the display
    // server, which is the thing this program exists to check: two readers of
    // one stream, and whichever gets there first is the one that sees anything.
    // The wake paths are checked on a pipe instead, which is the same wake-up
    // path and takes nothing from anybody.
    check_thread();
    check_open_modes();
    check_pipe_wake();

    int events = 0;
    if (strcmp(which, "native") == 0 || strcmp(which, "both") == 0) {
        pid_t pid = fork();
        if (pid == 0) {
            int r = read_native("/dev/mouse0", seconds);
            _exit(r < 0 ? 1 : (r & 0xff));
        }
        int status = 0;
        waitpid(pid, &status, 0);
        events += WEXITSTATUS(status);
    }
    if (strcmp(which, "evdev") == 0 || strcmp(which, "both") == 0) {
        pid_t pid = fork();
        if (pid == 0) {
            int r = read_evdev("/dev/input/event0", seconds);
            _exit(r < 0 ? 1 : (r & 0xff));
        }
        int status = 0;
        waitpid(pid, &status, 0);
        events += WEXITSTATUS(status);
    }

    printf("mousetest: %d events\n", events);
    return events & 0xff;
}