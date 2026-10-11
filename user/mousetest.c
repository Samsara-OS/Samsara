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

int main(int argc, char** argv) {
    /* Which stream to read. Both by default, native first, in two processes. */
    const char* which = argc > 1 ? argv[1] : "both";
    int seconds = argc > 2 ? atoi(argv[2]) : 15;

    check_open_modes();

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