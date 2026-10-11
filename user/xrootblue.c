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
 * The colour is blue because the result should be unmistakable in a screenshot:
 * a display that came up and drew nothing is black, and a display that drew
 * something is not.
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

int main(int argc, char** argv) {
    g_log = fopen("/tmp/xrootblue.out", "w");
    if (!g_log) g_log = stderr;
    const char* display = argc > 1 ? argv[1] : kDisplay;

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
     * masks are what make the same program draw blue on this framebuffer and
     * blue on one with the channels the other way round. Assembling a fixed
     * 0x0000FF would have drawn orange here, which is a colour that looks like a
     * bug and is not one. */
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
    XColor blue_color;
    blue_color.red = 0;
    blue_color.green = 0;
    blue_color.blue = 0xFFFF;
    blue_color.flags = DoRed | DoGreen | DoBlue;
    if (!XAllocColor(dpy, DefaultColormap(dpy, screen), &blue_color)) {
        note("xrootblue: the server cannot allocate a colour for this visual\n");
        XCloseDisplay(dpy);
        return 1;
    }
    unsigned long pixel = blue_color.pixel;
    char pm[7];
    hex6(pm, pixel);
    note("filling the root window with %s\n", pm);

    GC gc = XCreateGC(dpy, root, 0, NULL);
    if (!gc) {
        note("xrootblue: cannot create a graphics context\n");
        XCloseDisplay(dpy);
        return 1;
    }

    XSetForeground(dpy, gc, pixel);
    XFillRectangle(dpy, root, gc, 0, 0, width, height);

    /* The flush is the point of the program. `XFillRectangle` only queues a
     * request; nothing has been drawn until it has been sent and answered. The
     * server puts the root window's contents on the screen once the request is
     * processed, so without this the program exits having queued a rectangle
     * into a connection it then closes. */
    XSync(dpy, False);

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

    /* Watch the pointer for a while.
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
     * seen after that is movement this program did not cause.
     */
    {
        int screen_num = DefaultScreen(dpy);
        Window r = RootWindow(dpy, screen_num);
        XWarpPointer(dpy, None, r, 0, 0, 0, 0, 10, 10);
        XSync(dpy, False);

        Window qroot, qchild;
        int rx = -1, ry = -1, wx = -1, wy = -1;
        int mask = 0, seen = 0, first_x = -1, first_y = -1, last_x = -1, last_y = -1;
        char pm[7];
        for (int i = 0; i < 20; i++) {
            if (XQueryPointer(dpy, r, &qroot, &qchild, &rx, &ry, &wx, &wy, &mask)) {
                if (rx != last_x || ry != last_y) {
                    if (seen == 0) {
                        first_x = rx;
                        first_y = ry;
                    }
                    last_x = rx;
                    last_y = ry;
                    seen++;
                }
            }
            struct timespec nap = {0, 500 * 1000 * 1000};
            nanosleep(&nap, NULL);
        }
        hex6(pm, (unsigned long)(last_x < 0 ? 0 : last_x));
        note("xrootblue: pointer moved through %d positions, first (%d,%d) last (%d,%d)\n",
             seen, first_x, first_y, last_x, last_y);
    }

    XFreeGC(dpy, gc);
    XCloseDisplay(dpy);
    note("xrootblue: done\n");
    return 0;
}