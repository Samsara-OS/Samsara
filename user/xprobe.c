/* SPDX-License-Identifier: GPL-3.0-or-later */
/*
 * Which step of a terminal's startup leaves the display connection unable to
 * answer a request.
 *
 * xprobe's first version showed that each of these calls answers perfectly well
 * on a connection of its own: a named colour, an interned atom, a focus, all of
 * them returned. So the server is not refusing to answer, and the fault is not
 * in any one call. It is that something a terminal does *before* its first
 * reply-requiring request leaves the connection unable to answer it, and the
 * first reply-requiring request in a terminal's startup is XInternAtom.
 *
 * So this replays a terminal's startup in order, and writes a line after each
 * step. The line after the last step that ran is the last thing that worked, and
 * the step named after it is the one that broke the connection -- or, if every
 * step runs, the answer is that the culprit is a call this sequence does not
 * make, which is itself worth knowing.
 *
 * Output is a file rather than the console, because the console drops output
 * and a diagnostic that can be dropped is not a diagnostic.
 */

#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/Xft/Xft.h>
#include <fontconfig/fontconfig.h>
#include <locale.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <time.h>
#include <string.h>

static FILE *out;

static void
mark(const char *what)
{
	/*
	 * Rewritten, not appended.
	 *
	 * The answer to this program is one line long -- the last thing that
	 * worked -- and a log of every step is only useful if all of it survives
	 * the trip to whoever is reading it. The console splits long lines and
	 * eats the tail, so a long line is a short answer. One short line,
	 * overwritten each time, is the whole answer at every point.
	 */
	if (!out) {
		out = fopen("/tmp/xprobe.out", "w");
		if (!out)
			return;
	}
	rewind(out);
	fprintf(out, "%s", what);
	fflush(out);
}

/* A request that needs an answer, asked after every step.
 *
 * Without it a step that breaks the connection silently is indistinguishable
 * from a step that is merely slow, and the whole point is to tell those two
 * apart. XInternAtom is the ask because it is what a terminal asks, and because
 * it is small: one request, one reply.
 */
static void
ask(Display *dpy, const char *after)
{
	Atom a = XInternAtom(dpy, "_PROBE_AFTER", False);
	mark(a == None ? "Q-" : "Q.");
}

int
main(int argc, char **argv)
{
	Display *dpy;
	Colormap cmap;
	XColor col, exact;
	XGCValues gcvalues;
	GC gc;
	Pixmap buf;
	XftDraw *draw;
	Window win;
	Cursor cursor;

	if (argc > 1)
		setenv("DISPLAY", argv[1], 1);

	/* What a terminal does to its locale, in the order it does it: before a
	 * display is opened, and with the locale modifiers set as well. This is
	 * the one step of a terminal's startup the rest of this program does not
	 * do, and a terminal that hangs where this one does not is most likely
	 * hanging because of it. */
	setlocale(LC_CTYPE, "");
	mark("A1");

	dpy = XOpenDisplay(NULL);
	if (!dpy) {
		mark("N2");
		return 1;
	}
	mark("A3");
	ask(dpy, "open");

	XSetLocaleModifiers("");
	mark("A4");
	ask(dpy, "modifiers");

	/* What a terminal does to its font search. This is where fontconfig,
	 * FreeType and Xft all get pulled in and where a font is actually
	 * rasterised, and it is the largest single step here. */
	if (!FcInit())
		mark("F3");
	else
		mark("A3b");
	ask(dpy, "fontconfig");

	/* A font, actually opened and rasterised. A terminal does this before
	 * anything else that asks the server a question that needs an answer. */
	{
		FcPattern *pat = FcNameParse((const FcChar8 *)"monospace:pixelsize=16");

		if (pat) {
			XftFont *f = XftFontOpen(dpy, XDefaultScreen(dpy),
			                         pat, FcTrue);

			mark(f ? "A4" : "F4");
			if (f) {
				/*
				 * Whether the opened font can actually answer for the
				 * printable ASCII range, which is what a terminal asks
				 * before it sizes its cells. A font that opens but has
				 * no glyphs gives a zero-width cell, and a terminal
				 * then asks the server for a zero-sized pixmap.
				 *
				 * The numbers are digits, because the console eats
				 * everything else. 9 means "none".
				 */
				static const char ascii_printable[] =
				    " !\"#$%&'()*+,-./0123456789:;<=>?@"
				    "ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`"
				    "abcdefghijklmnopqrstuvwxyz{|}~";
				size_t ng = strlen(ascii_printable), n, missing = 0, anyink = 0;
				FT_UInt glyphs[128];
				XGlyphInfo ex[128];
				XGlyphInfo all;
				int lo = 0, hi = 0;
				char line[64];
				size_t k = 0;

				for (n = 0; n < ng; n++) {
					glyphs[n] = XftCharIndex(dpy, f,
					                         (FcChar32)(unsigned char)ascii_printable[n]);
					if (!glyphs[n])
						missing++;
				}
				XftGlyphExtents(dpy, f, glyphs, (int)ng, ex);
				for (n = 0; n < ng; n++) {
					int gx = ex[n].xOff >> 6;
					int gr = (ex[n].xOff + ex[n].width) >> 6;

					if (!ex[n].width)
						continue;
					anyink++;
					if (gx < lo)
						lo = gx;
					if (gr > hi)
						hi = gr;
				}
				memset(&all, 0, sizeof all);
				XftTextExtentsUtf8(dpy, f,
				                   (const FcChar8 *)ascii_printable, ng, &all);

				/*
				 * glyph coverage (one digit, 9 = none), then the cell
				 * width and height in pixels, each clamped to one
				 * digit, then the three numbers that produced them.
				 */
				line[k++] = (char)('0' + (missing == 0 ? 1 :
				                         missing == ng ? 9 : 2));
				line[k++] = (char)('0' + (hi - lo > 9 ? 9 : hi - lo < 0 ? 0 : hi - lo));
				line[k++] = (char)('0' + (f->ascent + f->descent > 9 ? 9 :
				                         f->ascent + f->descent < 0 ? 0 : f->ascent + f->descent));
				line[k++] = (char)('0' + (anyink == 0 ? 9 : anyink > 99 ? 9 : anyink / 10));
				line[k++] = (char)('0' + (all.xOff / (ng ? ng : 1) > 99 ? 9 :
				                         all.xOff / (ng ? ng : 1) / 10));
				line[k++] = (char)('0' + (f->ascent > 9 ? 9 : f->ascent < 0 ? 0 : f->ascent));
				line[k++] = (char)('0' + (f->descent > 9 ? 9 : f->descent < 0 ? 0 : f->descent));
				line[k] = 0;
				mark(line);

				XftFontClose(dpy, f);
			}
			FcPatternDestroy(pat);
		}
		ask(dpy, "font");
	}

	/* Colours. */
	cmap = XDefaultColormap(dpy, XDefaultScreen(dpy));
	memset(&col, 0, sizeof col);
	XAllocNamedColor(dpy, cmap, "black", &col, &exact);
	mark("A5");
	ask(dpy, "colour");

	/* Then the same 260 entries a terminal allocates, in the same order and by
	 * the same two calls: sixteen by name, the 216 cube by value, the rest
	 * greyscale. Volume is the point here. A server that loses track of which
	 * reply belongs to which request looks perfectly healthy after one request
	 * and hangs after two hundred, and no single-call test can see that. */
	{
		int i, ok = 1;

		for (i = 0; i < 16 && ok; i++) {
			XftColor c;

			ok = XftColorAllocName(dpy, XDefaultVisual(dpy, XDefaultScreen(dpy)),
			                       cmap, "black", &c) ? ok : 0;
			if (i == 15) {
				mark("A6");
				ask(dpy, "16 names");
			}
		}
		for (i = 16; i < 232 && ok; i++) {
			XRenderColor rc = { 0, 0x4000, 0x4000, 0x4000, 0 };
			XftColor c;

			ok = XftColorAllocValue(dpy, XDefaultVisual(dpy, XDefaultScreen(dpy)),
			                        cmap, &rc, &c) ? ok : 0;
			if (i == 231) {
				mark(ok ? "A7" : "F7");
				ask(dpy, "cube");
			}
		}
		for (i = 232; i < 256 && ok; i++) {
			XRenderColor rc = { 0, 0x1000, 0x1000, 0x1000, 0 };
			XftColor c;

			ok = XftColorAllocValue(dpy, XDefaultVisual(dpy, XDefaultScreen(dpy)),
			                        cmap, &rc, &c) ? ok : 0;
			if (i == 255) {
				mark(ok ? "A8" : "F8");
				ask(dpy, "grey");
			}
		}
		mark("A9");
	}

	/* The window and the drawing surface. */
	win = XCreateSimpleWindow(dpy, RootWindow(dpy, XDefaultScreen(dpy)),
	                          0, 0, 64, 24, 0, 0, 0);
	memset(&gcvalues, 0, sizeof gcvalues);
	gcvalues.graphics_exposures = False;
	gc = XCreateGC(dpy, win, GCGraphicsExposures, &gcvalues);
	buf = XCreatePixmap(dpy, win, 64, 24, DefaultDepth(dpy, XDefaultScreen(dpy)));
	XFillRectangle(dpy, buf, gc, 0, 0, 64, 24);
	mark("B1");
	ask(dpy, "window");

	draw = XftDrawCreate(dpy, buf,
	                     XDefaultVisual(dpy, XDefaultScreen(dpy)),
	                     cmap);
	mark("B2");
	ask(dpy, "draw");

	/* The input method. This is the one a terminal opens that nothing else
	 * does, and on this system it is the one that fails: there is no input
	 * method, and it fails by opening the locale a second time. */
	{
		XIM im = XOpenIM(dpy, NULL, NULL, NULL);

		mark(im ? "07 im opened" : "B7");
		ask(dpy, "input method");
	}

	/* The mouse cursor. */
	cursor = XCreateFontCursor(dpy, 68); /* XC_left_ptr; the constant
	                                     * header is not installed */
	XDefineCursor(dpy, win, cursor);
	mark("B8");
	ask(dpy, "cursor");

	/* Whether the server is wedged for everyone or only for the client it
	 * refused is the difference between a server bug and a stream bug, and it
	 * is the one question this program exists to answer.
	 *
	 * A second process opens its own connection at a moment chosen to be after
	 * the refusal below, asks the server something ordinary, and waits for the
	 * answer. If it gets one, the server is fine and only this connection is
	 * finished. If it does not, the server has stopped serving altogether, and
	 * nothing about this connection is particular. */
	{
		pid_t kid = fork();

		if (kid == 0) {
			struct timespec wait4 = { 5, 0 };
			Display *other;
			Atom probe;

			nanosleep(&wait4, NULL);
			other = XOpenDisplay(NULL);
			if (!other) {
				mark("Y1 no display");
				_exit(0);
			}
			probe = XInternAtom(other, "_OTHER", False);
			XSync(other, False);
			mark(probe == None ? "Y2 other client got nothing"
			                    : "Y3 other client is fine");
			XCloseDisplay(other);
			_exit(0);
		}
	}

	/* A terminal's window, and the point at which it stops.
	 *
	 * Everything above is setup; this is the terminal part -- a window with the
	 * event mask it asked for, a graphics context, a backing pixmap, a drawing
	 * surface over it, a cursor, the size hints, and then the map, after which a
	 * terminal waits to be told the window exists. Each step writes a letter and
	 * then makes a round trip, so the last letter written is the last step that
	 * completed. */
	{
		XSetWindowAttributes attrs;
		GC gc2;
		Pixmap buf2;
		XftDraw *draw2;
		Cursor cur;
		XSizeHints *sh;

		memset(&attrs, 0, sizeof attrs);
		attrs.background_pixel = col.pixel;
		attrs.border_pixel = col.pixel;
		attrs.bit_gravity = NorthWestGravity;
		attrs.event_mask = FocusChangeMask | KeyPressMask | KeyReleaseMask
			| ExposureMask | VisibilityChangeMask | StructureNotifyMask
			| ButtonMotionMask | ButtonPressMask | ButtonReleaseMask;
		attrs.colormap = cmap;
		win = XCreateWindow(dpy, RootWindow(dpy, XDefaultScreen(dpy)),
		                    0, 0, 114, 48, 0,
		                    XDefaultDepth(dpy, XDefaultScreen(dpy)),
		                    InputOutput,
		                    XDefaultVisual(dpy, XDefaultScreen(dpy)),
		                    CWBackPixel | CWBorderPixel | CWBitGravity
		                    | CWEventMask | CWColormap, &attrs);
		mark("D1");
		ask(dpy, "win");

		{
			XGCValues gcv;

			memset(&gcv, 0, sizeof gcv);
			gcv.graphics_exposures = False;
			gc2 = XCreateGC(dpy, win, GCGraphicsExposures, &gcv);
		}
		mark("D2");
		ask(dpy, "gc");

		buf2 = XCreatePixmap(dpy, win, 114, 48,
		                     DefaultDepth(dpy, XDefaultScreen(dpy)));
		mark("D3");
		ask(dpy, "pixmap");

		draw2 = XftDrawCreate(dpy, buf2,
		                      XDefaultVisual(dpy, XDefaultScreen(dpy)),
		                      cmap);
		mark("D4");
		ask(dpy, "draw");

		cur = XCreateFontCursor(dpy, 68);
		XDefineCursor(dpy, win, cur);
		mark("D5");
		ask(dpy, "cursor");

		sh = XAllocSizeHints();
		sh->flags = PSize | PResizeInc | PBaseSize | PMinSize;
		sh->width = 114;
		sh->height = 48;
		sh->width_inc = 6;
		sh->height_inc = 12;
		XSetWMNormalHints(dpy, win, sh);
		XFree(sh);
		mark("D6");
		ask(dpy, "hints");

		XMapWindow(dpy, win);
		mark("D7");
		ask(dpy, "map");

		for (int i = 0; i < 20; i++) {
			XEvent ev;

			if (!XPending(dpy))
				continue;
			XNextEvent(dpy, &ev);
			{
				static const char hex[] = "0123456789ABCDEF";
				char note[4];

				note[0] = 'M';
				note[1] = hex[(ev.type >> 4) & 0xf];
				note[2] = hex[ev.type & 0xf];
				note[3] = 0;
				mark(note);
			}
			if (ev.type == MapNotify)
				break;
		}
		mark("D8");
	}

	/* And the call a terminal makes next, and the one it hangs in. */
	mark("B9");
	{
		Atom a = XInternAtom(dpy, "_XEMBED", False);

		mark(a == None ? "Z2" : "Z1");
	}

	XCloseDisplay(dpy);
	mark("Z0");
	return 0;
}