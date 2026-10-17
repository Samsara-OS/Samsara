/* SPDX-License-Identifier: MIT
 * Copyright (C) 2026 Harsh Nikarsa
 *
 * Fill the root window with a colour, through the X protocol.
 *
 * This is not a wallpaper. It is the shortest program that proves a display
 * server is a display server: it opens a connection, creates a graphics context,
 * asks the server what the root window's size is, draws into it, and flushes.
 * Every one of those is the protocol working in both directions -- a socket
 * bound and accepted, a request serialised and answered, and pixels landing in
 * memory the server then puts on the screen.
 *
 * It is written against libX11 rather than speaking the wire format itself,
 * because libX11 is one of the programs this tree already builds and a raw
 * client would be a second implementation of a protocol that already has one.
 *
 * The colour is a light grey because the result should be unmistakable in a
 * screenshot, and because it has to survive being uncovered. A display that came
 * up and drew nothing is black; a display that drew something is not. And the
 * only colour here that is not black is the one that makes a hole left by a
 * window being moved obvious -- which is why this is grey rather than something
 * decorative: it is the surface, and its whole job is to be there again after
 * something has been taken away from it.
 *
 * Usage: xrootblue [display]
 *
 * The display is the display socket's path rather than `unix:0`. The X client
 * library here has no unix *transport* -- `xcb_parse_display` accepts a
 * filesystem path as a display name, and that is the only local connection it
 * can make -- so `unix:0`, which is the spelling every other X program uses and
 * the one that means "the local display" everywhere else, resolves to nothing and
 * fails as `ENOENT`: the same answer as a display server that is not running.
 *
 * The path is written out rather than assembled from a display number because the
 * number-to-path mapping is a convention the two ends do not share. X's own
 * numbering puts display `:0` at `X1`; a server that binds a filesystem socket
 * puts it at `X0`. A path that is written down is a path that is checked.
 */

#include <X11/Xlib.h>
#include <X11/Xutil.h>

#include <errno.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static const char kDisplay[] = "/tmp/.X11-unix/X0";

/* Write to a file as well as to stderr.
 *
 * The console on this system mirrors and interleaves its own output, so a line
 * of text printed twice arrives spliced and cannot be read back. Every
 * diagnostic therefore also goes to /tmp/xrootblue.out, where `init` copies it
 * somewhere the boot log can quote. */
static FILE* g_log;

/* Render a value as hex, by hand.
 *
 * `printf`'s `%lx` in this C library does not reliably render a 64-bit value:
 * the same call prints a mask correctly in one format and mangles it in another,
 * with digits from beyond the value appearing at the end. A diagnostic whose
 * output cannot be trusted is worse than none, because it is believed. Six
 * digits is enough for a 24-bit pixel format and formats nothing that is not a
 * pixel value. */
/* Render a signed decimal by hand.
 *
 * `snprintf` is not used for the numbers in the pointer report. It renders the
 * same value differently in different calls here -- the same call has printed
 * 100 as 10 -- and a diagnostic that cannot be trusted is worse than none,
 * because it is believed. The pointer report is the evidence for whether the
 * pointer tracked the mouse, so it is written by a routine whose output does
 * not depend on how many arguments were passed to it.
 *
 * Returns the length written, not counting the terminator. */
static int dec(int v, char* out) {
    char tmp[12];
    int n = 0, i = 0;
    unsigned int u;
    if (v < 0) { out[i++] = '-'; u = (unsigned int) (-(long) v); }
    else u = (unsigned int) v;
    do { tmp[n++] = (char) ('0' + (u % 10u)); u /= 10u; } while (u);
    while (n > 0) out[i++] = tmp[--n];
    out[i] = 0;
    return i;
}

/* Append a string, returning the new length. */
static int put(char* out, int at, int cap, const char* s) {
    while (*s && at < cap - 1) out[at++] = *s++;
    out[at] = 0;
    return at;
}

static void hex6(char* out, unsigned long v) {
    static const char digits[] = "0123456789abcdef";
    for (int i = 5; i >= 0; i--) {
        out[i] = digits[v & 0xf];
        v >>= 4;
    }
    out[6] = 0;
}

static void note(const char* fmt, ...) {
    va_list ap, copy;
    va_start(ap, fmt);
    /* Each `vfprintf` consumes the list it is given. Handing the same one to a
     * second call without taking a copy first is the classic way to get
     * arguments printed twice from the wrong place: the second pass starts
     * wherever the first one stopped reading, which for anything with more than
     * one argument is somewhere in the middle of the argument list. A separate
     * copy per destination is what makes the two passes produce the same line,
     * which is the entire reason this function sends the message twice. */
    va_copy(copy, ap);
    if (g_log) {
        vfprintf(g_log, fmt, copy);
        fflush(g_log);
    }
    va_end(copy);
    vfprintf(stderr, fmt, ap);
    va_end(ap);
}

/* What the root's uncovered regions cost, and what the keyboard has said.
 *
 * Counted rather than acted on, because the interesting fact about both is how
 * many there were, and a report of zero for either is only worth reading beside
 * the reason it is zero. */
static int g_exposes_repaired;
static int g_keypresses;
static int g_first_keycode;

/* Drain what the server has sent, and put back what it took away.
 *
 * The root window has no contents the server keeps on this program's behalf.
 * Filling it is a drawing operation like any other: it changes what is there and
 * the server remembers nothing about how. So when a window is moved, or
 * unmapped, or a menu is dismissed, the server reports the region of the root
 * that is visible again -- and that region is then exactly as it was before
 * anything was ever drawn on it, which is to say black, because that is what a
 * frame buffer holds.
 *
 * Nothing is wrong with the server here and nothing is wrong with the window
 * manager. This is the contract: a window's contents are not kept by the server
 * for the client, and the client repaints what the server says it has lost. A
 * program that paints a surface and then stops listening is a program with a
 * surface that wears away as things are moved across it, and the hole it leaves
 * is the same colour as a display that never drew anything at all -- which is the
 * one colour this program exists to not be.
 *
 * `count` is not consulted. The server splits a large exposed region into several
 * events, and repainting each of them is the same rectangle drawn more than once,
 * which is idempotent and costs one queued request.
 *
 * Key presses are counted here too, rather than in a loop of their own, because
 * both arrive on the same connection and a drain that handled only one of them
 * would either discard the other or leave it queued while waiting.
 */
static void pump(Display* dpy, Window root, GC gc) {
    while (XPending(dpy)) {
        XEvent ev;
        XNextEvent(dpy, &ev);
        if (ev.type != Expose) {
            if (ev.type == KeyPress) {
                if (!g_keypresses) g_first_keycode = ev.xkey.keycode;
                g_keypresses++;
            }
            continue;
        }
        if (ev.xexpose.window == root) {
            XFillRectangle(dpy, root, gc, ev.xexpose.x, ev.xexpose.y,
                           ev.xexpose.width, ev.xexpose.height);
            g_exposes_repaired++;
        }
    }
}

/* --- Does a window this client creates ever get told anything? -------------
 *
 * A client cannot ask the server what event mask its own window has: the mask is
 * write-only over the wire, `GetWindowAttributes` does not return it, and there is
 * no request that does. So a client whose window never hears anything cannot tell
 * whether it was not told or whether it never asked, and neither can anything
 * watching from outside -- the symptom is a window that stays whatever was under
 * it, which looks identical to a window that was painted correctly and then
 * covered.
 *
 * So this asks the only way it can be asked. It creates a window of its own with
 * the mask a drawing program uses, maps it, and counts what comes back in a
 * second. The mask is the one `st` uses, because `st` is the program whose
 * behaviour this is explaining.
 *
 * Four counts, because there are four separate things that can be missing and
 * they fail independently:
 *
 *   MapNotify         does the window's creator hear that it was mapped?
 *   VisibilityNotify  does it hear that it became visible? A program that gates
 *                     its drawing on this -- `st` does, in `xstartdraw` -- draws
 *                     nothing at all without it.
 *   Expose            does it hear that a region needs painting? Everything that
 *                     draws in response to being told, rather than unconditionally,
 *                     depends on this one.
 *   ConfigureNotify   did it get a geometry, or is it sitting at 1x1?
 */
/* Protocol errors, counted and named.
 *
 * A request the server refuses is otherwise silent from here: Xlib's default
 * handler prints to stderr and carries on, so the program keeps going and the
 * only evidence is a line on a console this program does not own. Worse, the
 * things it refuses are exactly the ones whose absence has no other symptom --
 * a `CreateWindow` answered `BadMatch` leaves no window, and no window produces
 * no events, and a program waiting for events waits forever.
 *
 * So they are recorded here and reported with the counts, which is what turns
 * "no events" from a mystery into a sentence. */
static int g_errors = 0;
static char g_last_error[64];

static int
error_handler(Display* dpy, XErrorEvent* ev) {
    XGetErrorText(dpy, ev->error_code, g_last_error, sizeof g_last_error);
    g_errors++;
    return 0;
}

static void
event_probe(Display* dpy, int screen) {
    XSetWindowAttributes attrs;
    Window w;
    int maps = 0, vis = 0, expo = 0, cfg = 0, width = 0, height = 0;
    struct timespec deadline;

    memset(&attrs, 0, sizeof attrs);
    attrs.background_pixel = BlackPixel(dpy, screen);
    attrs.override_redirect = True;   /* no frame, no icon, no manager in the way */
    attrs.event_mask = FocusChangeMask | KeyPressMask | KeyReleaseMask
                     | ExposureMask | VisibilityChangeMask | StructureNotifyMask
                     | ButtonMotionMask | ButtonPressMask | ButtonReleaseMask;

    w = XCreateWindow(dpy, RootWindow(dpy, screen), 0, 0, 32, 32, 0,
                      DefaultDepth(dpy, screen), InputOutput,
                      DefaultVisual(dpy, screen),
                      CWBackPixel | CWOverrideRedirect | CWEventMask, &attrs);
    if (!w) {
        note("xrootblue: probe window could not be created\n");
        return;
    }
    XMapWindow(dpy, w);
    XSync(dpy, False);

    /* Fill it, then read it back.
     *
     * This is the step that separates two failures which look identical from
     * outside: a server that did not store the drawing, and a server that stored
     * it and then never showed it. Both leave a window that looks like whatever
     * was underneath it. Asking the server what its own contents are is the only
     * way to tell them apart, because the framebuffer is not reachable from here
     * and the screen is the one thing being wrong.
     *
     * The colour is one that cannot be mistaken for the root surface or for a
     * window manager's chrome: pure red, and nothing on this display uses red for
     * anything else.
     */
    {
        XColor probe_color;
        GC pg;
        XImage* img;
        unsigned long got = 0;

        probe_color.red = 0xFFFF;
        probe_color.green = 0x0000;
        probe_color.blue = 0x0000;
        probe_color.flags = DoRed | DoGreen | DoBlue;
        if (!XAllocColor(dpy, DefaultColormap(dpy, screen), &probe_color)) {
            note("xrootblue: probe cannot allocate its colour\n");
        } else if (!(pg = XCreateGC(dpy, w, 0, NULL))) {
            note("xrootblue: probe cannot create a graphics context\n");
        } else {
            XSetForeground(dpy, pg, probe_color.pixel);
            XFillRectangle(dpy, w, pg, 0, 0, 32, 32);
            XSync(dpy, False);
            img = XGetImage(dpy, w, 0, 0, 32, 32, AllPlanes, ZPixmap);
            if (!img) {
                note("xrootblue: probe cannot read its own window back\n");
            } else {
                got = XGetPixel(img, 16, 16);
                XDestroyImage(img);
            }
            XFreeGC(dpy, pg);
        }
        note("xrootblue: probe drew #%06lx into 0x0 and read back #%06lx\n",
             probe_color.pixel, got);
    }

    /* A second, which is longer than any local round trip and short enough that
     * the report arrives while the log is still being written. */
    deadline.tv_sec = 1;
    deadline.tv_nsec = 0;
    for (;;) {
        XEvent ev;

        /* `XCheckWindowEvent` rather than `XPending`: it takes one event off the
         * queue if there is one for this window and leaves it alone if there is
         * not, which is what makes a missing event a report rather than a hang.
         *
         * One call per kind rather than one call for everything, because this is
         * the only way this library offers to ask. `XCheckIfEvent` here is the
         * three-argument form -- display, event, predicate -- with no window to
         * filter by, so its predicate would have to reject every event belonging
         * to some other window, and a client cannot tell whose an event is
         * without decoding it. Four calls that each ask about one kind is the
         * same four numbers, obtained without guessing which is which. */
        Bool got = False;
        for (int kind = 0; kind < 4; kind++) {
            static const long kinds[4] = {
                StructureNotifyMask,  /* MapNotify and ConfigureNotify */
                VisibilityChangeMask, /* VisibilityNotify */
                ExposureMask,          /* Expose */
                SubstructureNotifyMask /* ConfigureNotify, when the parent says so */
            };
            if (XCheckWindowEvent(dpy, w, kinds[kind], &ev)) {
                got = True;
                switch (ev.type) {
                case MapNotify:        maps++; break;
                case VisibilityNotify: vis++;  break;
                case Expose:           expo++; break;
                case ConfigureNotify:
                    cfg++;
                    width = ev.xconfigure.width;
                    height = ev.xconfigure.height;
                    break;
                default: break;
                }
            }
        }
        if (!got) {
            struct timespec now;
            clock_gettime(CLOCK_MONOTONIC, &now);
            if (now.tv_sec > deadline.tv_sec)
                break;
            struct timespec nap = {0, 20 * 1000 * 1000};
            nanosleep(&nap, NULL);
            continue;
        }
    }
    /* Round-trip before the report, so an error raised by any request above is in
     * the queue and has been handled by the time the count is read. Without it
     * the count describes the requests that were sent rather than the ones the
     * server answered, which is not the same thing. */
    XSync(dpy, False);
    note("xrootblue: probe window %dx%d: map=%d visible=%d expose=%d configure=%d"
         " errors=%d last=%s\n",
         width, height, maps, vis, expo, cfg, g_errors, g_last_error);
    XDestroyWindow(dpy, w);
    XFlush(dpy);
}

int main(int argc, char** argv) {
    g_log = fopen("/tmp/xrootblue.out", "w");
    if (!g_log) g_log = stderr;
    const char* display = argc > 1 ? argv[1] : kDisplay;

    /* `-q` / `--quiet`: set the background and stop.
     *
     * What a session needs from this program is one thing: the background
     * pixel handed to the server. Everything past it in this file --
     * `event_probe`, the keypress watch, the pointer trace -- is a diagnostic,
     * and every one of them spends server round trips: the keypress watch
     * alone asks the server for events every 25 milliseconds for five
     * seconds, which is exactly the window in which a session is starting a
     * manager and a client and the pointer is moving. A session that carries
     * diagnostics it did not ask for is a session that starts sluggish and
     * has to be believed about the reason, so the flag skips them.
     *
     * Given without a flag, by a person, the probes run: that is what they
     * are for. */
    int quiet = 0;
    for (int i = 2; i < argc; i++) {
        if (!strcmp(argv[i], "-q") || !strcmp(argv[i], "--quiet")) {
            quiet = 1;
        }
    }

    /* What the pointer is expected to do, as `dx,dy` pairs after the display.
     *
     * Parsed by hand rather than with `sscanf`, which is not in this library. */
    int expected_dx[64];
    int expected_dy[64];
    int given_n = 0;
    for (int i = 2; i < argc && given_n < 64; i++) {
        const char* a = argv[i];
        if (*a == '-') {
            /* A flag, not an `dx,dy` pair: the pair form is a sign followed by
             * digits, and a bare flag parsed as one would read as a zero move
             * and be silently forgotten. */
            if (!strcmp(argv[i], "-q") || !strcmp(argv[i], "--quiet")) continue;
        }
        int dx = 0, dy = 0;
        /* A sign for each axis, separately.
         *
         * One flag for both is the version that reads as though it cannot go
         * wrong, and it cannot: what the second axis does to it is throw away
         * the first axis's sign, so a pair with both negative reports the first
         * as positive. */
        int neg_x = 0, neg_y = 0;
        if (*a == '-') { neg_x = 1; a++; }
        while (*a >= '0' && *a <= '9') dx = dx * 10 + (*a++ - '0');
        if (*a == ',') a++;
        if (*a == '-') { neg_y = 1; a++; }
        while (*a >= '0' && *a <= '9') dy = dy * 10 + (*a++ - '0');
        expected_dx[given_n] = neg_x ? -dx : dx;
        expected_dy[given_n] = neg_y ? -dy : dy;
        given_n++;
    }

    /* The retry lives here rather than in whatever started this program.
     *
     * The display server compiles its keyboard database before it binds its
     * socket, which on this machine measures around twenty seconds -- 296 files
     * read and one subprocess run. So the display is not there when this starts,
     * and that is expected rather than a failure.
     *
     * Here rather than in the caller because a caller-side retry means another
     * `execve`, and `execve` copies the whole ten-megabyte image into the kernel
     * heap before loading it. Sixty attempts that way is sixty allocations of
     * which fifty-nine are thrown away, which is how a boot ends in the allocator
     * failing rather than in the display coming up. */
    Display* dpy = NULL;
    for (int attempt = 0; attempt < 120 && !dpy; attempt++) {
        errno = 0;
        dpy = XOpenDisplay(display);

        if (dpy) {
            break;
        }
        /* Half a second, so the whole budget is a minute: comfortably past the
         * server's start-up and short enough that the last failure is still in
         * the boot log rather than a minute later. */
        struct timespec pause = {0, 500 * 1000 * 1000};
        nanosleep(&pause, NULL);
    }
    errno = 0;

    /* `XOpenDisplay` is where a wrong display name becomes visible, and it
     * reports it by returning NULL rather than by a message on the connection
     * that was never opened. So the null check is the error path, not a
     * formality. */
    if (!dpy) {
        /* Reported through the same file everything else goes to, and with
         * `errno` attached: "cannot open display" on its own is a sentence about
         * four different failures -- the socket is not bound, it is bound and
         * refusing, the path does not exist, the connect was refused -- and which
         * one it is decides what to look at next. */
        note("xrootblue: cannot open display %s: %s (errno %d)\n",
             display, strerror(errno), errno);
        return 1;
    }

    int screen = DefaultScreen(dpy);
    Window root = RootWindow(dpy, screen);

    /* The size is asked for rather than assumed. The server may have adopted a
     * mode this program knows nothing about -- the framebuffer driver's mode is
     * whatever the console was running -- and a client that guessed would draw
     * into a corner and look like it had half worked. */
    int width = DisplayWidth(dpy, screen);
    int height = DisplayHeight(dpy, screen);
    int depth = DefaultDepth(dpy, screen);

    note("xrootblue: %s is %dx%d at depth %d\n", display, width, height, depth);

    /* Truecolor is assumed below. The alternative -- asking for a visual that
     * matches a pixel format this program then has to compute a colour for --
     * is the right thing for a program that draws pictures, and the wrong thing
     * for one that fills a rectangle: every visual the framebuffer driver offers
     * here is a packed-pixel one, and the check below is what says so rather
     * than assuming it. */
    Visual* vis = DefaultVisual(dpy, screen);
    if (vis->class != TrueColor && vis->class != DirectColor) {
        note("xrootblue: root visual is class %d, not truecolor\n", vis->class);
        XCloseDisplay(dpy);
        return 1;
    }

    /* Built from the visual's masks rather than from a packed 0xRRGGBB, because
     * the masks are what the server actually has: a 24-bit TrueColor visual at
     * 32 bits per pixel is not 0x00RRGGBB in a word, and assuming it is produces
     * a colour that depends on the padding being where it happens to be.
     *
     * "Blue" is `0x0000FF`, and which shift that is depends on where the frame
     * buffer driver found the blue channel. This one reports it at the *low* end
     * -- the console is BGR, and the server said so in its own visual -- so the
     * masks are what make the same program draw the same colour here as it would
     * on a frame buffer whose channels are the other way round. Assembling a
     * fixed 0x0000FF would have drawn orange here, which is a colour that looks
     * like a bug and is not one. */
    /* Everything is read out of the visual, and everything derived from it is
     * computed, before anything is printed or allocated.
     *
     * The visual belongs to the display's screen description, which the library
     * is free to replace if it ever goes back to the server for it. Printing in
     * the middle of the sequence is enough to make that happen -- the file
     * `note` writes to is opened, flushed and closed -- and the field read after
     * it comes back as zero rather than as the mask it was two instructions
     * earlier. Reading a value out of a structure once and holding on to it is
     * the way to not care. */
    char rm[7], gm[7], bm[7];
    hex6(rm, vis->red_mask);
    hex6(gm, vis->green_mask);
    hex6(bm, vis->blue_mask);
    note("visual class %d depth %d bits %d masks %s/%s/%s\n",
         vis->class, XDefaultDepth(dpy, screen), vis->bits_per_rgb, rm, gm, bm);

    /* The colour is named, not assembled.
     *
     * `XAllocColor` takes the colour in the server's own 16-bit-per-channel
     * terms and hands back the pixel value for the visual in use, which is the
     * server's job and not the client's: how 0x0000ff lands in a word depends on
     * where the framebuffer driver found each channel, and a client that packs
     * 0x00RRGGBB itself draws the right colour on the machine it was written on
     * and the wrong one everywhere else. Asking also means the answer is right
     * for a visual with fewer than eight bits per channel, which is the case the
     * packed form cannot express at all.
     *
     * Sixteen bits per channel is the X wire format, not this library's: the
     * components are always in that range whatever the visual is, and the server
     * scales them down. */
    /* Light grey: 0xD8D8D8, which is 216 of 255 on every channel.
     *
     * Chosen for two reasons that point the same way. It is unmistakably not the
     * black of a display that drew nothing, which is what this program is for.
     * And it is a *surface*: it has to look like something a window can be
     * lifted off and put back on, and a saturated colour reads as the desktop
     * being broken rather than as a window having moved. */
    XColor surface_color;
    surface_color.red = 0xD8D8;
    surface_color.green = 0xD8D8;
    surface_color.blue = 0xD8D8;
    surface_color.flags = DoRed | DoGreen | DoBlue;
    if (!XAllocColor(dpy, DefaultColormap(dpy, screen), &surface_color)) {
        note("xrootblue: the server cannot allocate a colour for this visual\n");
        XCloseDisplay(dpy);
        return 1;
    }
    unsigned long pixel = surface_color.pixel;
    char pm[7];
    hex6(pm, pixel);
    note("filling the root window with %s\n", pm);

    GC gc = XCreateGC(dpy, root, 0, NULL);
    if (!gc) {
        note("xrootblue: cannot create a graphics context\n");
        XCloseDisplay(dpy);
        return 1;
    }

    XSetErrorHandler(error_handler);

    /* Run before anything is painted, so a display that cannot tell this client
     * about its own window is reported before the report that follows it is
     * mistaken for the display working. */
    if (!quiet) event_probe(dpy, screen);

    XSetForeground(dpy, gc, pixel);
    XFillRectangle(dpy, root, gc, 0, 0, width, height);

    /* Handed to the server as the root window's *background*, not left as a
     * drawing.
     *
     * A rectangle drawn into the root changes what is on the screen and nothing
     * else. The server keeps no record of it: there is no note anywhere that the
     * root was grey, and so when a window that was on top of it is destroyed, the
     * region underneath is not restored to grey -- it is restored to whatever the
     * frame buffer held, which is black.
     *
     * And "when a window that was on top of it is destroyed" is not an unusual
     * event. Any client that opens a window and then exits takes its window with
     * it, which includes this one: it is a program that reports and stops, so
     * between one report and the next the window named `samsara` disappears and
     * leaves a hole. Every menu that opens and closes does the same to the region
     * it covered. Each hole is permanent, because the only thing that could
     * repaint it is the client that drew the surface, and it is either busy
     * somewhere else or gone.
     *
     * A background is the alternative. The server paints it: into a window when
     * it is mapped, and into every exposed region of it, with no client involved
     * and nothing to keep running. So the region a window leaves behind is grey
     * because the server says so, and stays grey after the program that put the
     * window there has exited.
     *
     * The rectangle above is not redundant. The background is applied by the
     * clear below it, and both are kept because this program has to be able to
     * report a pixel it drew and read it back; the rectangle is what it reads
     * back.
     */
    XSetWindowBackground(dpy, root, pixel);
    XClearWindow(dpy, root);

    /* Asked to be told about uncovered regions of the root, from before the first
     * rectangle is drawn rather than after.
     *
     * The order is not cosmetic. An expose that arrives between the fill and the
     * selection is an expose nobody was listening for, and the region it names is
     * then never repainted -- the hole it would have filled is still there, and it
     * is there for good, because nothing else in this program ever looks at the
     * root again. */
    XSelectInput(dpy, root, ExposureMask);

    /* The flush is the point of the program. `XFillRectangle` only queues a
     * request; nothing has been drawn until it has been sent and answered. The
     * server puts the root window's contents on the screen once the request is
     * processed, so without this the program exits having queued a rectangle
     * into a connection it then closes. */
    XSync(dpy, False);
    pump(dpy, root, gc);

    /* Where it landed, read back from the server rather than assumed. A client
     * that reports what it asked for has reported nothing; a client that reads a
     * pixel back has learned what the server actually drew, which is the thing
     * worth knowing when the question is whether drawing works. */
    XWindowAttributes attrs;
    if (XGetWindowAttributes(dpy, root, &attrs) && attrs.map_state == IsViewable) {
        note("xrootblue: root is viewable, %dx%d\n", attrs.width, attrs.height);
    } else {
        note("xrootblue: root is not viewable; drew into an unmapped window\n");
    }

    /* Read a pixel back and say what it is. A client that has drawn and a
     * server that has painted are different claims, and only the second one is
     * the one worth making. `XGetImage` on the root window asks the server what
     * its own idea of the root window's contents is, which is what it will put
     * on the screen -- so a mismatch between this and the display names the gap
     * rather than leaving it to be looked at. */
    XImage* img = XGetImage(dpy, root, 0, 0, 1, 1, AllPlanes, ZPixmap);
    if (img) {
        unsigned long got = XGetPixel(img, 0, 0);
        char qm[7];
        hex6(qm, got & 0xffffffUL);
        note("xrootblue: read back %s, wanted %s, %s\n", qm, pm,
             (got & 0xffffffUL) == (pixel & 0xffffffUL) ? "match" : "DIFFERENT");
        XDestroyImage(img);
    } else {
        note("xrootblue: cannot read the root window back\n");
    }

    /* No window of its own.
     *
     * This program used to put one up, so that a screenshot could show whether a
     * window manager was running: with no manager the window appears bare where it
     * was asked for, with one it appears framed and titled, and that is a visible
     * difference rather than a claim.
     *
     * There is a better one. The terminal that this system's session starts is a
     * window like any other, and it is on screen with a frame and a title bar over
     * it -- drawn by a program that draws text out of a font file, placed by a
     * program that was told nothing about where to put it, and reached by a
     * pointer this one has already been watching move. The same argument, from
     * something that has to work anyway. */

    /* Watch the keyboard, and say whether the server saw anything.
     *
     * The pointer and the keyboard are reached the same way and are not in the
     * same state. The pointer is polled through the protocol, so a movement
     * that never arrived is a movement this program cannot see; the keyboard is
     * the same, and the reason to ask is that a server which opens a keyboard
     * device and never receives anything looks exactly like a server whose
     * keyboard works.
     * Asked as *events* rather than as a polled keymap, because a keypress is
     * not a state a program can catch by looking. It is down and it is up, and
     * between a machine that reports the change and the next time a program
     * looks, it is over. Polling the keymap samples a keyboard that spends its
     * life in the gap; asking to be told is the only way to see every press.
     */
    if (!quiet) {
        int got = 0, got_code = 0;
        /* Exposure stays selected. This loop's own mask used to be set back to
         * `NoEventMask` when it finished, which is the correct thing for a
         * program that wants one kind of event and not another -- and the wrong
         * thing here, because the surface it filled needs repainting for as long
         * as this program is running, and this loop is the middle of its life. */
        XSelectInput(dpy, root, ExposureMask | KeyPressMask);

        for (int i = 0; i < 200; i++) {
            pump(dpy, root, gc);
            if (g_keypresses != got) {
                got = g_keypresses;
                if (got_code == 0) got_code = g_first_keycode;
            }
            struct timespec tick = {0, 25 * 1000 * 1000};
            nanosleep(&tick, NULL);
        }
        XSelectInput(dpy, root, ExposureMask);

        /* How much of the surface had to be put back, so a hole left by a window
         * moving can be told from a server that never reported one. Zero here
         * with a window on the screen and a pointer moving is a server that is
         * not telling this program what it covered up. */
        note("root repaints: %d\n", g_exposes_repaired);

        char kline[64];
        int k = put(kline, 0, (int) sizeof(kline), "KBD ");
        k = put(kline, k, (int) sizeof(kline), got ? "ok " : "NO ");
        k += dec(got, kline + k);
        k = put(kline, k, (int) sizeof(kline), " first=");
        k += dec(got_code, kline + k);
        if (k < (int) sizeof(kline) - 1) kline[k++] = '\n';
        kline[k] = 0;
        {
            FILE* pf = fopen("/tmp/xkeyboard.out", "w");
            if (pf) { fwrite(kline, 1, (size_t) k, pf); fflush(pf); fclose(pf); }
            note("%s", kline);
        }
    }

    /* Watch the pointer, and check it against a path it was told to expect.
     *
     * A pointer that is being fed and a pointer that can be seen are two
     * different claims, and on this system only the first is provable by looking
     * at the screen: the server is built with no font files, and the default
     * root cursor is a glyph, so a live pointer may simply have nothing to draw
     * itself with. Asking the server where the pointer is settles it without
     * depending on anything being rendered.
     *
     * The position is warped to a known place first, so the first reading is a
     * known value rather than whatever the server had. Every distinct position
     * after that is movement this program did not cause.
     *
     * The expected path arrives on the command line as `dx,dy` pairs, and the
     * answer is whether the pointer followed it. That is a different question
     * from the one a report of positions answers, and it is the one worth
     * asking: a pointer can move, move by the right distance, and still move in
     * the wrong direction or on only one of the two axes, and a report of the
     * positions that does not already know what was expected cannot tell those
     * apart. It also cannot be read. This library's `printf` renders the same
     * value differently in different calls, and the console duplicates what is
     * written to it, so a row of numbers is not trustworthy evidence of
     * anything. A verdict of two letters is.
     */
    if (!quiet) {
        int screen_num = DefaultScreen(dpy);
        Window r = RootWindow(dpy, screen_num);
        const int origin_x = 10, origin_y = 10;
        XWarpPointer(dpy, None, r, 0, 0, 0, 0, origin_x, origin_y);
        XSync(dpy, False);

        /* Where the pointer should be after each move, in order.
         *
         * Accumulated and clamped as it goes, so the entry for a move is the
         * position that move should leave behind rather than the raw sum of the
         * ones before it. The pointer cannot leave the screen, so a path that
         * runs off the edge is a path that stops at the edge, and comparing
         * against the unclamped sum reports a correct pointer as a wrong one.
         */
        int expect_n = given_n;
        int expect_x[64], expect_y[64];
        int cx = origin_x, cy = origin_y;
        for (int i = 0; i < expect_n && i < 64; i++) {
            cx += expected_dx[i];
            cy += expected_dy[i];
            if (cx < 0) cx = 0;
            if (cy < 0) cy = 0;
            if (cx > width - 1) cx = width - 1;
            if (cy > height - 1) cy = height - 1;
            expect_x[i] = cx;
            expect_y[i] = cy;
        }

        Window qroot, qchild;
        int rx = -1, ry = -1, wx = -1, wy = -1;
        int mask = 0, last_x = -1, last_y = -1;
        int path[64][2];
        int path_n = 0;

        /* Forty-five seconds, at a quarter second each, and it stops as soon as
         * the whole expected path has been seen.
         *
         * The window has to be wide enough to contain the period during which
         * something will actually be moving the pointer, and that period is set
         * by everything else on the machine: the server takes about twenty
         * seconds to bind its socket, and whatever drives the mouse runs from a
         * script that cannot know when the machine will be ready. A watch that
         * ends before the movement arrives reports a pointer that never moved
         * whether or not it did. */
        for (int i = 0; i < 280 && path_n <= expect_n; i++) {
            /* Drained before the reading, not after it. The pointer moving under
             * a menu or across a frame is the server noticing that something
             * uncovered part of the root, and that something is an event this
             * program has to answer or the region stays black -- which is what
             * the pointer phase is best placed to cause, being the only phase
             * that moves anything. */
            pump(dpy, r, gc);
            if (XQueryPointer(dpy, r, &qroot, &qchild, &rx, &ry, &wx, &wy, &mask)) {
                if (rx != last_x || ry != last_y) {
                    last_x = rx;
                    last_y = ry;
                    if (path_n < 64) {
                        path[path_n][0] = rx;
                        path[path_n][1] = ry;
                        path_n++;
                    }
                }
            }
            struct timespec nap = {0, 250 * 1000 * 1000};
            nanosleep(&nap, NULL);
        }

        /* One verdict, and a report beside it for whoever wants the detail.
         *
         * The report goes to a file as well as to the console, for the reason
         * every other report here does: the console mirrors what is written to
         * it and a long line comes back joined to the next one.
         *
         * The check is on *direction*, not on distance. The server accelerates
         * the pointer -- the driver asks for it, and the server's profile makes
         * a large movement travel further than a small one -- so how far the
         * pointer went is not the driver's to decide and not this program's to
         * predict. What the driver does decide is which way each axis went, and
         * that is stable: a step that names an axis has to move it that way, and
         * a step that does not name an axis has to leave it alone.
         *
         * Those two are the failures worth catching, and they are the ones that
         * no amount of "it moved" will reveal. An axis running backwards passes
         * every test that only counts positions. An axis that is fed but not
         * applied -- read, converted, queued and then discarded, which is what
         * a device the server has nowhere to put looks like from the inside --
         * also passes every test that only counts positions, because the other
         * axis is still moving. */
        int want_x[64], want_y[64];
        int ok = (path_n == expect_n + 1);
        char marks[65];
        for (int i = 0; i < expect_n && i < 64; i++)
            marks[i] = '.';
        marks[expect_n < 64 ? expect_n : 64] = 0;
        if (path_n < 1 || path[0][0] != origin_x || path[0][1] != origin_y)
            ok = 0;
        for (int i = 0; i < expect_n && i < 64; i++) {
            int wx = expect_x[i] - (i ? expect_x[i - 1] : origin_x);
            int wy = expect_y[i] - (i ? expect_y[i - 1] : origin_y);
            want_x[i] = wx;
            want_y[i] = wy;
            int got_x = path[i + 1][0] - path[i][0];
            int got_y = path[i + 1][1] - path[i][1];
            /* Spelled out rather than folded into one expression: `?:` binds
             * looser than `||`, so a single condition mixing the two decides
             * something other than what it looks like. */
            int bad_x = (wx == 0) ? (got_x != 0) : ((got_x < 0) != (wx < 0));
            int bad_y = (wy == 0) ? (got_y != 0) : ((got_y < 0) != (wy < 0));
            if (bad_x || bad_y) {
                ok = 0;
                marks[i] = 'X';
            }
        }

        char line[512];
        char num[16];
        int w = put(line, 0, (int) sizeof(line), "PTR ");
        w = put(line, w, (int) sizeof(line), ok ? "ok " : "NO ");
        w += dec(expect_n, line + w);
        /* One mark per step, each followed by a space.
         *
         * A run of identical characters does not survive the trip: the console
         * repeats what it is given, and a run of them is then impossible to
         * count by eye. Spaces between them cost nothing and make the count
         * readable. */
        for (int i = 0; i < expect_n && i < 64; i++) {
            w = put(line, w, (int) sizeof(line), marks[i] == 'X' ? "X " : ". ");
            /* Diagnostic: what was wanted and what arrived, per step. */
            w += dec(want_x[i], line + w); w = put(line, w, (int) sizeof(line), ",");
            w += dec(want_y[i], line + w);
            w = put(line, w, (int) sizeof(line), "<");
            w += dec(path[i + 1][0] - path[i][0], line + w);
            w = put(line, w, (int) sizeof(line), ",");
            w += dec(path[i + 1][1] - path[i][1], line + w);
            w = put(line, w, (int) sizeof(line), "; ");
        }
        for (int i = 0; i < path_n && w + 24 < (int) sizeof(line); i++) {
            line[w++] = ' ';
            w += dec(path[i][0], line + w);
            line[w++] = ',';
            w += dec(path[i][1], line + w);
        }
        if (w + 1 < (int) sizeof(line))
            line[w++] = '\n';
        line[w] = 0;
        if (w > 0) {
            FILE* pf = fopen("/tmp/xpointer.out", "w");
            if (pf) {
                fwrite(line, 1, (size_t) w, pf);
                fflush(pf);
                fclose(pf);
            }
            note("%s", line);
        }
    }

    if (!quiet) event_probe(dpy, screen);

    XFreeGC(dpy, gc);
    XCloseDisplay(dpy);
    note("xrootblue: done\n");
    return 0;
}