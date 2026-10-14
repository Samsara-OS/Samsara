// SPDX-License-Identifier: MIT
// Copyright (C) 2026 Harsh Nikarsa

// A drawing test for the terminal's font path, drawn once and immediately.
//
// Why this exists: the bold face renders correctly when it is rasterised on its
// own, so a defect that only shows up inside the terminal is in the code that
// draws it rather than in the face. This is the way to see that code's output --
// it draws the same string twice, once bold and once not, at the same positions,
// and draws before the window is mapped rather than in response to an Expose, so
// what is on the screen is this program's output and not the server's idea of
// when to ask for it.
//
// The grid is st's grid: `cw` columns of `cw` pixels, rows of `ch` pixels,
// baseline at the face's ascent, which is exactly what xmakeglyphfontspecs() does.

#include <stdio.h>
#include <string.h>

#include <X11/Xlib.h>
#include <X11/Xft/Xft.h>

static const char* const kFont =
    "monospace:pixelsize=16:antialias=true:hinting=true:autohint=false";

/* Draw `s` at cell (`col`, `row`), from `font`, in `pixel`.
 *
 * The display, visual and colormap are passed rather than read out of the
 * XftDraw, because XftDraw is opaque in this Xft and the three are what the
 * colour allocation needs anyway. They are the screen's own, which is the same
 * pair every terminal client allocates against.
 */
static void
draw(Display* dpy, XftDraw* drawable, XftFont* font, const char* s, int col, int row,
     int cw, int ch, int ascent, unsigned long pixel) {
    XRenderColor color = { .alpha = 0xffff };
    XftColor xft;
    int len = (int) strlen(s);

    color.red   = (pixel >> 16) & 0xff;
    color.green = (pixel >> 8) & 0xff;
    color.blue  = pixel & 0xff;
    color.red   = color.red * 0x101;
    color.green = color.green * 0x101;
    color.blue  = color.blue * 0x101;
    XftColorAllocValue(dpy, DefaultVisual(dpy, DefaultScreen(dpy)),
                      DefaultColormap(dpy, DefaultScreen(dpy)),
                      &color, &xft);

    XftDrawStringUtf8(drawable, &xft, font, col * cw, row * ch + ascent,
                      (const FcChar8*) s, len);
}

int
main(void) {
    Display* dpy;
    int screen;
    Window win, root;
    XftFont* regular;
    XftFont* bold;
    XftDraw* drawable;
    XSetWindowAttributes attrs;
    GC gc;
    int cw, ch, ascent;

    dpy = XOpenDisplay((char*) 0);
    if (!dpy) {
        fprintf(stderr, "fontdraw: cannot open display\n");
        return 1;
    }
    screen = DefaultScreen(dpy);
    root = RootWindow(dpy, screen);

    regular = XftFontOpenName(dpy, screen, kFont);
    if (!regular) {
        fprintf(stderr, "fontdraw: cannot open the regular face\n");
        return 1;
    }
    bold = XftFontOpenName(dpy, screen,
                           "monospace:pixelsize=16:antialias=true:hinting=true:"
                           "autohint=false:weight=bold");
    if (!bold) {
        fprintf(stderr, "fontdraw: cannot open the bold face\n");
        return 1;
    }

    /* The cell, and the two questions that decide whether bold text lands where
     * regular text lands.
     *
     * The cell is computed in whole pixels the way st computes it, so the
     * numbers here are the numbers st uses. Xft reports ascent and advance in
     * 26.6 fixed point, so they are shifted down before being compared --
     * compared in fixed point, a whole-pixel difference of one looks like 1/64
     * of a pixel and everything looks equal.
     *
     *   BASE  bold sits on the same baseline as regular
     *   BASEn bold sits n pixels higher or lower
     *
     * This is the question, because st draws each run at its own face's ascent:
     *
     *     yp = winy + font->ascent;
     *
     * where `font` is the face the run's attributes select. If the two faces
     * disagree about their ascent then bold text in a row of regular text is
     * drawn at a different height from the rest of the row, which reads as
     * "slightly off" rather than as anything a font file would be blamed for.
     */
    int reg_adv  = (regular->max_advance_width + 0x3f) >> 6;
    int bold_adv = (bold->max_advance_width + 0x3f) >> 6;
    int reg_asc  = (regular->ascent + 0x3f) >> 6;
    int bold_asc = (bold->ascent + 0x3f) >> 6;
    int reg_desc = (regular->descent + 0x3f) >> 6;
    int bold_desc = (bold->descent + 0x3f) >> 6;

    cw = reg_adv;
    ch = reg_asc + reg_desc;
    ascent = reg_asc;

    /* Printed as words because the console this goes out on mirrors its output
     * and eats digits: a number read back through it is not the number that was
     * written, and a comparison that looks like a verdict is not one. */
    fprintf(stderr, "fontdraw: regular is %s\n", regular ? "OPEN" : "NULL");
    fprintf(stderr, "fontdraw: bold is %s\n", bold ? "OPEN" : "NULL");
    fprintf(stderr, "fontdraw: advance %s\n",
            reg_adv == bold_adv ? "SAME" : "DIFFERENT");
    fprintf(stderr, "fontdraw: ascent %s\n",
            reg_asc == bold_asc ? "SAME" : "DIFFERENT");
    fprintf(stderr, "fontdraw: descent %s\n",
            reg_desc == bold_desc ? "SAME" : "DIFFERENT");
    fprintf(stderr, "fontdraw: cell fits bold %s\n",
            ch >= bold_asc + bold_desc ? "ROOM" : "CROWDED");

    memset(&attrs, 0, sizeof attrs);
    attrs.background_pixel = 0x101010;
    attrs.border_pixel = 0x101010;
    attrs.override_redirect = True;
    win = XCreateSimpleWindow(dpy, root, 40, 40, cw * 24, ch * 10, 0,
                              0x101010, 0x101010);
    XMapWindow(dpy, win);

    gc = XCreateGC(dpy, win, 0, NULL);
    drawable = XftDrawCreate(dpy, win,
                             DefaultVisual(dpy, screen),
                             DefaultColormap(dpy, screen));

    /* Row 0: the same four words twice, plain. Row 2: the same, bold. Nothing
     * else differs, so anything visible between the two rows is the bold path. */
    if (!regular || !bold) {
        fprintf(stderr, "fontdraw: a face is missing, cannot draw\n");
        fflush(stderr);
        return 1;
    }
    draw(dpy, drawable, regular, "OS Kernel Host Arch Uptime",
         1, 0, cw, ch, ascent, 0xffffff);
    draw(dpy, drawable, regular, "OS Kernel Host Arch Uptime",
         1, 1, cw, ch, ascent, 0xffffff);
    draw(dpy, drawable, bold, "OS Kernel Host Arch Uptime",
         1, 3, cw, ch, ascent, 0xffd070);
    draw(dpy, drawable, bold, "OS Kernel Host Arch Uptime",
         1, 4, cw, ch, ascent, 0xffd070);

    /* A rule at the baseline of row 4 and at the top of row 4, so a shift of the
     * bold text against the grid is visible as text sitting off the rule. */
    XSetForeground(dpy, gc, 0x3060a0);
    XDrawLine(dpy, win, gc, 0, 4 * ch + ascent, cw * 24, 4 * ch + ascent);
    XDrawLine(dpy, win, gc, 0, 4 * ch, cw * 24, 4 * ch);

    XFlush(dpy);
    XSync(dpy, False);
    fprintf(stderr, "fontdraw: drawn\n");
    fflush(stderr);

    /* Left running: the screenshot is taken while it is still on screen. */
    for (;;) {
        XEvent ev;
        XNextEvent(dpy, &ev);
    }
    return 0;
}