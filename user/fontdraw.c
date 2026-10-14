// SPDX-License-Identifier: MIT
// Copyright (C) 2026 Harsh Nikarsa

// A drawing test for the terminal's font path.
//
// Why this exists: the bold face rasterises correctly on its own, so a defect
// that only shows up inside a terminal is in the code that draws it rather than
// in the face. This draws the same string from the regular face and from the
// bold one, at the same cell positions, on the grid a terminal uses, with
// nothing else differing -- so anything visible between the two rows is the
// bold path.
//
// The window is override-redirect and the drawing is repeated on every Expose.
// Both are load-bearing. A window that a window manager manages is not mapped
// until the manager has decided where it goes, so drawing straight after
// XMapWindow draws into an unmapped window and the result is discarded; and a
// window that is mapped by the server is handed its contents back on the first
// Expose, so a client that draws only once paints nothing at all. The second
// version of this program did both wrong, and the symptom -- an empty window,
// and therefore a conclusion that windows did not render here -- was a fact
// about this program rather than about the terminal.
//
// The cell is derived from the faces themselves the way a terminal derives it,
// so the numbers here are the numbers a terminal uses. Xft reports metrics in
// 26.6 fixed point, so they are shifted down to whole pixels before being
// compared: in fixed point a whole-pixel difference of one is a sixty-fourth of
// a pixel and everything looks equal.
//
// What it reports is printed as verdicts rather than numbers, because the
// console this goes out on mirrors its output and eats digits. A number read
// back through it is not the number that was written, and it was a number that
// once made this look like four separate findings.

#include <stdio.h>
#include <string.h>

#include <X11/Xlib.h>
#include <X11/Xft/Xft.h>

static const char* const kFont =
    "monospace:pixelsize=16:antialias=true:hinting=true:autohint=false";
static const char* const kBoldFont =
    "monospace:pixelsize=16:antialias=true:hinting=true:autohint=false:weight=bold";

/* The face both rows are drawn from, the bold one, and the grid. */
static struct {
    Display* dpy;
    XftFont* regular;
    XftFont* bold;
    XftDraw* drawable;
    Window win;
    GC gc;
    int cw;
    int ch;
    int ascent;
} g;

/* Draw `s` from `font`, at cell (`col`, `row`), in `pixel`.
 *
 * The display, visual and colormap are passed rather than read out of the
 * XftDraw, because XftDraw is opaque in this Xft and the three are what the
 * colour allocation needs anyway. They are the screen's own, which is the pair
 * every terminal client allocates against.
 */
static void
draw(XftFont* font, const char* s, int col, int row, unsigned long pixel) {
    XRenderColor color = { .alpha = 0xffff };
    XftColor xft;
    int len = (int) strlen(s);
    int screen = DefaultScreen(g.dpy);

    color.red = ((pixel >> 16) & 0xff) * 0x101;
    color.green = ((pixel >> 8) & 0xff) * 0x101;
    color.blue = (pixel & 0xff) * 0x101;
    XftColorAllocValue(g.dpy, DefaultVisual(g.dpy, screen),
                       DefaultColormap(g.dpy, screen), &color, &xft);

    XftDrawStringUtf8(g.drawable, &xft, font, col * g.cw,
                      row * g.ch + g.ascent, (const FcChar8*) s, len);
}

/* Repaint the whole window.
 *
 * Called once at startup and again on every Expose, because a client that draws
 * only before its window is mapped is painting something nobody will see.
 */
static void
paint(void) {
    int cw = g.cw, ch = g.ch;

    /* Fill the background rather than relying on the window's own, so what is
     * on screen is what was drawn here and not a colour left over from a
     * previous Expose. */
    XSetForeground(g.dpy, g.gc, 0x101010);
    XFillRectangle(g.dpy, g.win, g.gc, 0, 0, cw * 24, ch * 10);

    /* The grid, one hairline per cell, so a glyph sitting outside its own cell
     * is visible as ink over a hairline rather than as an impression. */
    XSetForeground(g.dpy, g.gc, 0x202028);
    for (int x = 0; x <= cw * 24; x += cw)
        XDrawLine(g.dpy, g.win, g.gc, x, 0, x, ch * 10);
    for (int y = 0; y <= ch * 10; y += ch)
        XDrawLine(g.dpy, g.win, g.gc, 0, y, cw * 24, y);

    /* Rows 0 and 1 are regular; rows 3 and 4 are the same string from the bold
     * face. Same cells, same baseline, same colour for each pair. */
    draw(g.regular, "OS Kernel Host Arch Uptime", 1, 0, 0xffffff);
    draw(g.regular, "OS Kernel Host Arch Uptime", 1, 1, 0xffffff);
    draw(g.bold, "OS Kernel Host Arch Uptime", 1, 3, 0xffd070);
    draw(g.bold, "OS Kernel Host Arch Uptime", 1, 4, 0xffd070);

    XFlush(g.dpy);
}

int
main(void) {
    Display* dpy;
    int screen, reg_adv, bold_adv, reg_asc, bold_asc, reg_desc, bold_desc;
    XSetWindowAttributes attrs;
    Window root;

    dpy = XOpenDisplay((char*) 0);
    if (!dpy) {
        fprintf(stderr, "fontdraw: cannot open display\n");
        return 1;
    }
    screen = DefaultScreen(dpy);
    root = RootWindow(dpy, screen);

    g.regular = XftFontOpenName(dpy, screen, kFont);
    g.bold = XftFontOpenName(dpy, screen, kBoldFont);
    if (!g.regular || !g.bold) {
        fprintf(stderr, "fontdraw: a face is %s\n",
                !g.regular ? "MISSING regular" : "MISSING bold");
        return 1;
    }

    reg_adv = (g.regular->max_advance_width + 0x3f) >> 6;
    bold_adv = (g.bold->max_advance_width + 0x3f) >> 6;
    reg_asc = (g.regular->ascent + 0x3f) >> 6;
    bold_asc = (g.bold->ascent + 0x3f) >> 6;
    reg_desc = (g.regular->descent + 0x3f) >> 6;
    bold_desc = (g.bold->descent + 0x3f) >> 6;

    g.cw = reg_adv;
    g.ascent = reg_asc;
    g.ch = reg_asc + reg_desc;

    fprintf(stderr, "fontdraw: advance %s\n",
            reg_adv == bold_adv ? "SAME" : "DIFFERENT");
    fprintf(stderr, "fontdraw: ascent %s\n",
            reg_asc == bold_asc ? "SAME" : "DIFFERENT");
    fprintf(stderr, "fontdraw: descent %s\n",
            reg_desc == bold_desc ? "SAME" : "DIFFERENT");
    fprintf(stderr, "fontdraw: cell fits bold %s\n",
            g.ch >= bold_asc + bold_desc ? "ROOM" : "CROWDED");

    /* The width the terminal now derives, computed the same way st's patched
     * xloadfonts() does: the span from the leftmost ink to the rightmost across
     * every face, and never less than an advance.
     *
     * XftGlyphExtents reports the outline's box rather than the rasterised
     * bitmap, so this is not bit-for-bit what FreeType hands the renderer; it is
     * what st asks for, which is the thing whose value decides whether the
     * answer is ten or eleven. Printed as a verdict, because digits do not
     * survive the console.
     */
    {
        static const char printable[] =
            " !\"#$%&'()*+,-./0123456789:;<=>?@"
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`"
            "abcdefghijklmnopqrstuvwxyz{|}~";
        XftFont* faces[2];
        FT_UInt glyphs[sizeof(printable)];
        XGlyphInfo extents[sizeof(printable)];
        size_t nglyphs = strlen(printable), i, n;
        int lo = 0, hi = 0, cellw;

        faces[0] = g.regular;
        faces[1] = g.bold;
        for (i = 0; i < 2; i++) {
            n = 0;
            while (n < nglyphs) {
                glyphs[n] = XftCharIndex(dpy, faces[i],
                                         (FcChar32) (unsigned char) printable[n]);
                if (!glyphs[n++])
                    break;
            }
            if (n < nglyphs)
                continue;
            XftGlyphExtents(dpy, faces[i], glyphs, (int) nglyphs, extents);
            for (n = 0; n < nglyphs; n++) {
                int gx = extents[n].xOff >> 6;
                int gr = (extents[n].xOff + extents[n].width) >> 6;
                if (!extents[n].width)
                    continue;
                if (gx < lo)
                    lo = gx;
                if (gr > hi)
                    hi = gr;
            }
        }
        cellw = hi - lo;
        if (cellw < reg_adv)
            cellw = reg_adv;
        fprintf(stderr, "fontdraw: ink reaches left of the pen %s\n",
                lo < 0 ? "YES" : "NO");
        fprintf(stderr, "fontdraw: derived cell is %s\n",
                cellw > reg_adv ? "WIDER than the advance" : "the advance");
    }

    memset(&attrs, 0, sizeof attrs);
    attrs.background_pixel = 0x101010;
    attrs.border_pixel = 0x101010;
    attrs.override_redirect = True;
    attrs.event_mask = ExposureMask;

    /* XCreateWindow and not XCreateSimpleWindow: the simple form takes no
     * attributes, so every one of the above -- including the override-redirect
     * that keeps the window manager's hands off it -- would be silently
     * dropped, and the drawing would go to a window that is never mapped. */
    g.win = XCreateWindow(dpy, root, 40, 40, g.cw * 24, g.ch * 10, 0,
                          CopyFromParent, InputOutput, CopyFromParent,
                          CWBackPixel | CWBorderPixel | CWOverrideRedirect
                              | CWEventMask,
                          &attrs);
    XStoreName(dpy, g.win, "fontdraw");
    XMapWindow(dpy, g.win);

    g.gc = XCreateGC(dpy, g.win, 0, NULL);
    g.drawable = XftDrawCreate(dpy, g.win, DefaultVisual(dpy, screen),
                               DefaultColormap(dpy, screen));
    fflush(stderr);

    paint();
    XSync(dpy, False);
    fprintf(stderr, "fontdraw: drawn\n");
    fflush(stderr);

    /* Left running: the screenshot is taken while it is still on screen, and an
     * Expose may still need answering. */
    for (;;) {
        XEvent ev;
        XNextEvent(dpy, &ev);
        if (ev.type == Expose && ev.xexpose.count == 0)
            paint();
    }
    return 0;
}