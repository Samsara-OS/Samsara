/* SPDX-License-Identifier: MIT
 * Copyright (C) 2026 Harsh Nikarsa
 *
 * Walk the font stack one step at a time, and say which step was the last to
 * finish.
 *
 * A font client makes five things happen in order before it can draw a character:
 * it opens a display, it initialises the font search, it names a font, it gets
 * a face back, and it asks what that face's cell is. If one of them fails the
 * program is told; if one of them *hangs*, the program is told nothing at all --
 * there is no return, so there is no message, and the symptom is a window that
 * never appears and a process that is still there.
 *
 * That is the case worth having a program for. Which of the five it is changes
 * what to look at, and a single "the terminal does not start" does not say. So
 * each step is announced before it is entered and confirmed after it returns, and
 * the last line in the log is the name of the step that was entered and not
 * left.
 *
 * The steps are the ones st itself performs, in the order it performs them, so
 * that "the last line is <X>" means "st is in <X>".
 *
 * Usage: fonttest [display]
 *
 * The display is a path rather than `unix:0`, for the reason every other program
 * in this tree's reason: the X client library here has no unix transport.
 */

#include <X11/Xlib.h>
#include <X11/Xft/Xft.h>
#include <X11/extensions/Xrender.h>
#include <errno.h>
#include <sys/stat.h>

#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static const char kDisplay[] = "/tmp/.X11-unix/X0";
static const char kFont[] =
    "monospace:pixelsize=16:antialias=false:autohint=false:hinting=false";

/* Written to a file as well as to stderr.
 *
 * The console on this system mirrors and interleaves its own output, so a line
 * printed twice arrives spliced and cannot be read back -- and a program whose
 * output is interleaved cannot be trusted to have run the steps in the order it
 * says it did, which is the only thing it is for. */
static FILE* g_log;

static void step(const char* name) {
    if (g_log) {
        fprintf(g_log, "fonttest: -> %s\n", name);
        fflush(g_log);
    }
    fprintf(stderr, "fonttest: -> %s\n", name);
}

static void done(const char* name, const char* detail) {
    if (g_log) {
        fprintf(g_log, "fonttest: <- %s%s%s\n", name, detail ? ": " : "",
                detail ? detail : "");
        fflush(g_log);
    }
    fprintf(stderr, "fonttest: <- %s%s%s\n", name, detail ? ": " : "",
            detail ? detail : "");
}

int main(int argc, char** argv) {
    g_log = fopen("/tmp/fonttest.out", "w");
    if (!g_log) g_log = stderr;

    const char* display = argc > 1 ? argv[1] : kDisplay;

    step("open display");
    Display* dpy = XOpenDisplay(display);
    if (!dpy) {
        done("open display", "FAILED");
        return 1;
    }
    done("open display", display);

    step("screen");
    int screen = DefaultScreen(dpy);
    done("screen", "ok");


    step("XAllocNamedColor, before any font is opened");
    {
        /* The request a colour *by name* turns into. Asked here, before anything
         * else, and asked again at the end of this program after four faces have
         * been opened. Two answers to the same question, with the font handling
         * in between, is what separates "this call does not work" from "this
         * call stops working once something else has happened" -- and from
         * outside those are the same symptom: a program that is still there. */
        XColor screen_c, exact_c;
        char detail[140];
        if (XAllocNamedColor(dpy, DefaultColormap(dpy, screen), "black",
                             &screen_c, &exact_c))
            snprintf(detail, sizeof(detail), "black pixel 0x%lx, exact %04x/%04x/%04x",
                     (unsigned long) screen_c.pixel, (unsigned) exact_c.red,
                     (unsigned) exact_c.green, (unsigned) exact_c.blue);
        else
            snprintf(detail, sizeof(detail), "returned 0");
        done("XAllocNamedColor, before any font is opened", detail);
    }

    step("XParseColor");
    /* The three requests underneath a colour allocation, asked directly and in
     * the order the library asks them.
     *
     * These are here before anything else on purpose. A colour allocation is the
     * first thing a client does that the *server* has to answer rather than the
     * filesystem, and a request that is not answered is a program that is still
     * there with no window and no message. Asking the pieces separately says
     * which of the three is the one that does not come back. */
    {
        XColor c;
        char detail[160];
        if (XParseColor(dpy, DefaultColormap(dpy, screen), "black", &c))
            snprintf(detail, sizeof(detail), "black is %04x/%04x/%04x",
                     (unsigned) c.red, (unsigned) c.green, (unsigned) c.blue);
        else
            snprintf(detail, sizeof(detail), "XParseColor returned 0");
        done("XParseColor", detail);
    }

    step("XRenderQueryFormats");
    done("XRenderQueryFormats", XRenderQueryFormats(dpy) ? "ok" : "returned 0");

    step("XRenderFindStandardFormat");
    {
        XRenderPictFormat* pf = XRenderFindStandardFormat(dpy, PictStandardARGB32);
        char detail[80];
        if (pf)
            snprintf(detail, sizeof(detail), "id %d, depth %d, type %d",
                     (int) pf->id, (int) pf->depth, (int) pf->type);
        else
            snprintf(detail, sizeof(detail), "not found");
        done("XRenderFindStandardFormat", detail);
    }

    step("XRenderCreateSolidFill");
    {
        /* A server resource whose only job is to name a colour. Its identifier
         * comes back in the reply, and a reply this server gets wrong is a
         * resource identifier that is not a resource -- which is not noticed
         * here, and is noticed several calls later as a fault on a wild pointer. */
        XRenderColor rc;
        Picture fill;
        char detail[80];
        memset(&rc, 0, sizeof(rc));
        rc.red = rc.green = rc.blue = 0x2020;
        rc.alpha = 0xffff;
        fill = XRenderCreateSolidFill(dpy, &rc);
        snprintf(detail, sizeof(detail), "picture id %lu (0x%lx)",
                 (unsigned long) fill, (unsigned long) fill);
        done("XRenderCreateSolidFill", detail);
    }

    step("XftColorAllocName, first thing on the connection");
    {
        XftColor out;
        XVisualInfo tpl;
        XVisualInfo* vi;
        int nvis = 0;
        char detail[140];
        memset(&tpl, 0, sizeof(tpl));
        tpl.visualid = XVisualIDFromVisual(DefaultVisual(dpy, screen));
        tpl.screen = screen;
        vi = XGetVisualInfo(dpy, VisualIDMask | VisualScreenMask, &tpl, &nvis);
        if (!vi) {
            done("XftColorAllocName", "XGetVisualInfo found no visual");
            XCloseDisplay(dpy);
            return 1;
        }
        memset(&out, 0, sizeof(out));
        if (XftColorAllocName(dpy, vi->visual, DefaultColormap(dpy, screen),
                              "black", &out)) {
            snprintf(detail, sizeof(detail),
                     "visual 0x%lx depth %d, pixel 0x%lx", (unsigned long) vi->visualid,
                     (int) vi->depth, (unsigned long) out.pixel);
        } else {
            snprintf(detail, sizeof(detail), "visual 0x%lx: returned 0",
                     (unsigned long) vi->visualid);
        }
        done("XftColorAllocName, first thing on the connection", detail);
        XFree(vi);
    }

    step("FcInit");
    /* The whole of the font search, loaded: the configuration file, the
     * directories it names, and the index of every font in them. This is the step
     * that is slow, because it is the step that reads a font file. */
    if (!FcInit()) {
        done("FcInit", "FAILED");
        XCloseDisplay(dpy);
        return 1;
    }
    done("FcInit", "ok");

    FcResult res = FcResultNoMatch;

    step("FcNameParse");
    FcPattern* pattern = FcNameParse((const FcChar8*) kFont);
    if (!pattern) {
        done("FcNameParse", "FAILED");
        XCloseDisplay(dpy);
        return 1;
    }
    done("FcNameParse", kFont);

    step("FcConfigUptoDate");
    FcBool up = FcConfigUptoDate(NULL);
    done("FcConfigUptoDate", up ? "index is current" : "index is stale");

    step("FcFontMatch");
    /* The font search, alone: which file does this name mean, if any. No display,
     * no X, no rendering -- so a hang here is a hang in the search and a hang
     * after it is not. */
    {
        FcPattern* m = FcFontMatch(NULL, pattern, &res);
        if (!m) {
            done("FcFontMatch", "FAILED: nothing matched");
            FcPatternDestroy(pattern);
            XCloseDisplay(dpy);
            return 1;
        }
        FcChar8* file = 0;
        FcChar8* family = 0;
        if (FcPatternGetString(m, FC_FILE, 0, &file) == FcResultMatch && file) {
            done("FcFontMatch", (const char*) file);
        } else {
            done("FcFontMatch", "matched, but with no file");
        }
        (void) family;
        FcPatternDestroy(m);
    }

    step("XRenderQueryExtension");
    /* The first thing a font client asks the server about rendering, and so the
     * first place a font client can wait on a server that does not answer. Asked
     * before the face is opened rather than inside it, because the two are
     * indistinguishable from the outside: a client that hangs with a face open and
     * a client that hangs opening a face look the same until one of them is
     * skipped. */
    {
        int op = 0, ev = 0;
        if (!XRenderQueryExtension(dpy, &op, &ev)) {
            done("XRenderQueryExtension", "FAILED: the server has no RENDER");
        } else {
            char detail[64];
            snprintf(detail, sizeof(detail), "major %d minor %d", op, ev);
            done("XRenderQueryExtension", detail);
        }
    }

    step("XRoundTrip");
    /* A request and its reply, with nothing in between. The server has answered
     * an extension query by now, so this is not the first thing that has come
     * back -- but it is the first one that *must* come back before the client can
     * continue, and a server that answers one request and not the next is a
     * server whose answers cannot be relied on rather than a client that is
     * wrong. */
    XSync(dpy, False);
    done("XRoundTrip", "ok");

    step("FreeType on the matched file");
    /* Open the file the search chose, and rasterise a glyph out of it, with no
     * X involved at all.
     *
     * The point of the division: everything above this line is a library reading
     * configuration and a directory listing, and this line is the first one that
     * parses five megabytes of font. Everything below is libXft, which is a thin
     * layer over the two. So this line says which of the three the next one is
     * stuck in. */
    {
        FcChar8* file = 0;
        FcPattern* m = FcFontMatch(NULL, pattern, &res);
        if (!m || FcPatternGetString(m, FC_FILE, 0, &file) != FcResultMatch || !file) {
            done("FreeType on the matched file", "FAILED: no file to open");
            if (m) FcPatternDestroy(m);
            XCloseDisplay(dpy);
            return 1;
        }
        /* `m` is deliberately *not* destroyed here. `file` points into it -- into
         * the pattern's own string storage -- and every path below names a file
         * through that pointer. Destroying the pattern first and using the pointer
         * afterwards reads freed memory, and what comes back is a path of
         * whatever the allocator has since put there: `stat` then answers EINVAL
         * for a file that exists, which is a fault that looks like a filesystem
         * problem and is a fault in this program. */

        FT_Library ftlib;
        if (FT_Init_FreeType(&ftlib)) {
            done("FreeType on the matched file", "FAILED: no FreeType library");
            XCloseDisplay(dpy);
            return 1;
        }
        /* What the file looks like from here, before asking a library about it.
         *
         * A font that cannot be opened is one of three things: not there, not the
         * size it claims, or not readable. Those are three different faults in
         * three different layers, and a rasteriser's error code does not tell them
         * apart -- it says "cannot open" for all three.
         */
        {
            struct stat st;
            char detail[200];
            int fd;
            ssize_t got;
            unsigned char head[4] = {0, 0, 0, 0};
            FILE* fp;

            detail[0] = 0;
            /* Three paths, so that a failure names *what* failed rather than only
             * that something did. The configuration file was written by the same
             * loop as the fonts and is known to be there -- fontconfig's match has
             * already been answered from it -- so a path that fails and a path that
             * works in the same call separates "this file is not there" from
             * "this call is not working". */
            {
                const char* probe[3];
                int n;
                probe[0] = "/etc/fonts/fonts.conf";
                probe[1] = (const char*) file;
                probe[2] = "/usr/share/fonts/freefont";
                for (n = 0; n < 3; n++) {
                    struct stat s2;
                    int e;
                    errno = 0;
                    if (stat(probe[n], &s2) == 0) {
                        int len = snprintf(detail + strlen(detail),
                                           sizeof(detail) - strlen(detail),
                                           "%s[%lld mode %o] ", probe[n],
                                           (long long) s2.st_size,
                                           (unsigned) s2.st_mode);
                        (void) len;
                    } else {
                        e = errno;
                        snprintf(detail + strlen(detail),
                                 sizeof(detail) - strlen(detail),
                                 "%s[errno %d] ", probe[n], e);
                    }
                }
            }

            errno = 0;
            fd = open((const char*) file, O_RDONLY);
            snprintf(detail + strlen(detail), sizeof(detail) - strlen(detail),
                     "; open: fd %d errno %d", fd, errno);
            if (fd < 0) {
                errno = 0;
                fp = fopen((const char*) file, "rb");
                snprintf(detail + strlen(detail), sizeof(detail) - strlen(detail),
                         "; fopen: %p errno %d", (void*) fp, errno);
                if (fp) fclose(fp);
            } else {
                got = read(fd, head, 4);
                snprintf(detail + strlen(detail), sizeof(detail) - strlen(detail),
                         "; read: %ld errno %d; bytes %02x %02x %02x %02x",
                         (long) got, errno, head[0], head[1], head[2], head[3]);
                close(fd);
            }
            done("the matched file, read directly", detail);
        }

        FT_Face face = 0;
        {
            FT_Error e = FT_New_Face(ftlib, (const char*) file, 0, &face);
            if (e) {
                char detail[64];
                snprintf(detail, sizeof(detail), "FAILED: error %d", (int) e);
                done("FreeType on the matched file", detail);
                XCloseDisplay(dpy);
                return 1;
            }
        }
        done("FreeType on the matched file", face->family_name ? face->family_name : "?");

        step("the face's own character map");
        FT_UInt gid = FT_Get_Char_Index(face, 'A');
        done("the face's own character map", gid ? "found 'A'" : "no 'A'");
        step("the loaded slot");
        {
            /* What the slot holds, and what rendering it says.
             *
             * The format is the question worth asking first. `FT_Render_Glyph`
             * takes a slot that already has an *outline* in it and produces a
             * bitmap from that outline; a slot holding a bitmap already is not
             * something it knows how to rasterise, and it answers with an error
             * rather than a picture. So the two facts are reported together: the
             * format says which of the two happened, and the code says why. */
            char d2[128];
            snprintf(d2, sizeof(d2), "format %d, %d outline points, %d contours",
                     (int) face->glyph->format, (int) face->glyph->outline.n_points,
                     (int) face->glyph->outline.n_contours);
            done("the loaded slot", d2);

            FT_Error e = FT_Render_Glyph(face->glyph, FT_RENDER_MODE_NORMAL);
            snprintf(d2, sizeof(d2), "smooth: error %d, bitmap %ux%u, pitch %d",
                     (int) e, (unsigned) face->glyph->bitmap.width,
                     (unsigned) face->glyph->bitmap.rows,
                     (int) face->glyph->bitmap.pitch);
            done("FT_Render_Glyph (smooth)", d2);

            /* The monochrome rasteriser: a different code path, and the one a
             * bitmap-oriented system would use anyway. */
            e = FT_Render_Glyph(face->glyph, FT_RENDER_MODE_MONO);
            snprintf(d2, sizeof(d2), "mono: error %d, bitmap %ux%u, pitch %d",
                     (int) e, (unsigned) face->glyph->bitmap.width,
                     (unsigned) face->glyph->bitmap.rows,
                     (int) face->glyph->bitmap.pitch);
            done("FT_Render_Glyph (mono)", d2);
        }

        FT_Done_Face(face);
        FT_Done_FreeType(ftlib);
        FcPatternDestroy(m);
    }

    if (getenv("XFT_DEBUG")) fprintf(stderr, "fonttest: XFT_DEBUG is set\n");

    step("XftInit");
    /* libXft's own initialisation, separate from fontconfig's: the library's
     * configuration, which is not the same file and is built once per process. */
    if (!XftInit(NULL)) {
        done("XftInit", "FAILED");
        XCloseDisplay(dpy);
        return 1;
    }
    done("XftInit", "ok");

    step("XftFontMatch");
    /* The match, through libXft rather than through fontconfig directly. This is
     * where the library substitutes what it knows about the screen and the
     * visual into the pattern, and it is a *different pattern* from the one it
     * was given: what comes back names a file, and the one that went in did not.
     *
     * Which matters, because the step after this one needs the file. Every later
     * step therefore works on the pattern that came out of here rather than on
     * the one that went in. */
    FcPattern* matched = NULL;
    {
        FcResult r2 = FcResultNoMatch;
        matched = XftFontMatch(dpy, screen, pattern, &r2);
        if (!matched) {
            done("XftFontMatch", "FAILED: nothing matched");
            XCloseDisplay(dpy);
            return 1;
        }
        FcChar8* f2 = 0;
        if (FcPatternGetString(matched, FC_FILE, 0, &f2) == FcResultMatch && f2)
            done("XftFontMatch", (const char*) f2);
        else
            done("XftFontMatch", "matched, with no file");
    }

    step("XftFontInfoCreate");
    /* The library's table of what is in a face at a size, built once and cached
     * per process. */
    {
        XftFontInfo* fi = XftFontInfoCreate(dpy, matched);
        if (!fi) {
            done("XftFontInfoCreate", "FAILED");
            FcPatternDestroy(matched);
            XCloseDisplay(dpy);
            return 1;
        }
        done("XftFontInfoCreate", "ok");
        XftFontInfoDestroy(dpy, fi);
    }

    step("XftFontOpenPattern");
    /* The face itself, from the same matched pattern. */
    XftFont* font = XftFontOpenPattern(dpy, matched);
    FcPatternDestroy(matched);
    if (!font) {
        done("XftFontOpenPattern", "FAILED: no face");
        XCloseDisplay(dpy);
        return 1;
    }
    done("XftFontOpenPattern", "ok");

    step("XftFontOpenName");
    /* The call a terminal actually makes: name in, face out, with the match done
     * inside. Run as its own step because it is the only one of these that
     * matches a *string*, and a caller that has a pattern and a caller that has a
     * name are two different shapes of the same question. */
    {
        XftFont* byname = XftFontOpenName(dpy, screen, kFont);
        if (!byname) {
            done("XftFontOpenName", "FAILED: no face");
            XftFontClose(dpy, font);
            XCloseDisplay(dpy);
            return 1;
        }
        done("XftFontOpenName", "ok");
        XftFontClose(dpy, byname);
    }

    step("cell metrics");
    /* The cell, not the face: a terminal does not ask what a character looks
     * like, it asks how many pixels wide and tall the next character's place is,
     * and it computes the whole grid from that. A face with no cell is a face no
     * grid can be built from. */
    {
        char cell[80];
        snprintf(cell, sizeof(cell), "w=%d h=%d ascent=%d descent=%d",
                 font->max_advance_width, font->height, font->ascent, font->descent);
        done("cell metrics", cell);
        if (font->max_advance_width <= 0 || font->height <= 0) {
            done("cell metrics", "FAILED: no usable cell");
            XftFontClose(dpy, font);
            XCloseDisplay(dpy);
            return 1;
        }
    }

    step("render a glyph");
    /* The whole reason the chain exists: a character, and pixels. A font client
     * that has opened a face and can report its cell but cannot rasterise a glyph
     * has everything but the one thing it is for. */
    {
        FT_UInt index = XftCharIndex(dpy, font, 'A');
        if (!index) {
            done("render a glyph", "FAILED: no glyph for 'A'");
            XftFontClose(dpy, font);
            XCloseDisplay(dpy);
            return 1;
        }
        XftFontLoadGlyphs(dpy, font, FcTrue, &index, 1);
        /* The face is behind a lock, and the lock is the whole point of the two
         * calls: the structure a caller can see has no face in it, and the glyph
         * slot is reached through the library rather than through a field. */
        FT_Face face = XftLockFace(font);
        FT_GlyphSlot slot = face ? face->glyph : 0;
        /* Reported and stepped over rather than fatal. What is being asked here
         * is not "does a glyph render" but "how far does a client get", and a
         * program that stops at the first thing that does not work cannot answer
         * the second question. */
        char detail[64];
        if (!slot) {
            done("render a glyph", "no face behind the lock");
        } else if (!slot->bitmap.rows || !slot->bitmap.buffer) {
            snprintf(detail, sizeof(detail), "slot format %d, %d outline points, no bitmap",
                     (int) slot->format, (int) slot->outline.n_points);
            done("render a glyph", detail);
        } else {
            snprintf(detail, sizeof(detail), "'A' is %ux%u", slot->bitmap.width,
                     slot->bitmap.rows);
            done("render a glyph", detail);
        }
        XftUnlockFace(font);
    }

    step("XRenderQueryFormats");
    /* The picture formats the server has, which is the first thing a font client
     * asks for and the first request of its own it makes. It is here because it
     * is the boundary: everything above it is a library reading files, and
     * everything below it is the client talking to the display server. */
    {
        /* No format list comes back: this client library asks once and keeps the
         * answer for the life of the connection, so the question is a Status and
         * the answer is a side effect. Which is the reason it is worth asking
         * about at all -- a request whose whole effect is to fill a cache is the
         * kind that is easy to leave out of a server and impossible to notice
         * until a program waits for the reply. */
        Status st = XRenderQueryFormats(dpy);
        char detail[80];
        snprintf(detail, sizeof(detail), "status %d", (int) st);
        done("XRenderQueryFormats", detail);
    }

    step("XftColorAllocValue");
    /* A colour given as three numbers, which is how a program states a colour it
     * worked out rather than looked up. It is resolved by allocating a picture
     * solid fill and asking the server what pixel it landed on. */
    {
        XRenderColor c;
        XftColor out;
        memset(&c, 0, sizeof(c));
        c.red = 0x2020;
        c.green = 0x2020;
        c.blue = 0x2020;
        c.alpha = 0xffff;
        if (!XftColorAllocValue(dpy, DefaultVisual(dpy, screen),
                                DefaultColormap(dpy, screen), &c, &out)) {
            done("XftColorAllocValue", "FAILED");
            XftFontClose(dpy, font);
            XCloseDisplay(dpy);
            return 1;
        }
        XftColorFree(dpy, DefaultVisual(dpy, screen),
                     DefaultColormap(dpy, screen), &out);
        done("XftColorAllocValue", "ok");
    }

    step("XftColorAllocName");
    /* A colour given by name, which is a lookup and therefore a different request
     * from the one above: the server is asked to parse the name against its colour
     * table, and then to allocate what came back. */
    {
        XftColor out;
        if (!XftColorAllocName(dpy, DefaultVisual(dpy, screen),
                               DefaultColormap(dpy, screen), "black", &out)) {
            done("XftColorAllocName", "FAILED");
            XftFontClose(dpy, font);
            XCloseDisplay(dpy);
            return 1;
        }
        XftColorFree(dpy, DefaultVisual(dpy, screen),
                     DefaultColormap(dpy, screen), &out);
        done("XftColorAllocName", "ok");
    }

    step("256 colour allocations");
    /* A terminal's whole palette, allocated one entry at a time.
     *
     * Not decoration: this is what a terminal does immediately after opening its
     * font, before it creates a window, and it is two hundred and fifty-six
     * separate round trips. One of them that the server does not answer is
     * indistinguishable, from outside, from a font that never opened -- the
     * program is simply still there, with no window and no message. */
    {
        int i, ok = 0, bad = -1;
        XftColor c[256];
        XRenderColor v;
        for (i = 0; i < 256; i++) {
            memset(&v, 0, sizeof(v));
            v.red = v.green = v.blue = (unsigned short)(i * 257);
            v.alpha = 0xffff;
            if (!XftColorAllocValue(dpy, DefaultVisual(dpy, screen),
                                    DefaultColormap(dpy, screen), &v, &c[i])) {
                bad = i;
                break;
            }
            ok++;
        }
        char detail[80];
        snprintf(detail, sizeof(detail), "%d of 256 allocated, first failure %d", ok, bad);
        for (i = 0; i < ok; i++)
            XftColorFree(dpy, DefaultVisual(dpy, screen),
                         DefaultColormap(dpy, screen), &c[i]);
        done("256 colour allocations", detail);
    }

    step("XAllocNamedColor, after the font handling");
    {
        XColor screen_c, exact_c;
        char detail[140];
        if (XAllocNamedColor(dpy, DefaultColormap(dpy, screen), "black",
                             &screen_c, &exact_c))
            snprintf(detail, sizeof(detail), "black pixel 0x%lx", (unsigned long) screen_c.pixel);
        else
            snprintf(detail, sizeof(detail), "returned 0");
        done("XAllocNamedColor, after the font handling", detail);
    }

    step("what else is on the display");
    /* Every window the server has, and whether each is mapped.
     *
     * This is the question that separates "a client has not got as far as
     * creating a window" from "a client has a window and the server is not
     * showing it", and nothing else available here tells those two apart: both
     * look like an empty screen. */
    {
        Window r = RootWindow(dpy, screen), rootr = 0, parentr = 0;
        Window* kids = 0;
        unsigned nk = 0;
        char detail[200];
        int n, len = 0;
        if (XQueryTree(dpy, r, &rootr, &parentr, &kids, &nk)) {
            for (n = 0; n < (int) nk && len < (int) sizeof(detail) - 24; n++) {
                XWindowAttributes wa;
                int mapped = -1;
                if (XGetWindowAttributes(dpy, kids[n], &wa))
                    mapped = wa.map_state == IsViewable;
                len += snprintf(detail + len, sizeof(detail) - len,
                                "[%d %dx%d@%d,%d %s]", (int) kids[n],
                                wa.width, wa.height, wa.x, wa.y,
                                mapped == 1 ? "viewable" : "not viewable");
            }
            if (!nk) snprintf(detail, sizeof(detail), "no children");
            if (kids) XFree(kids);
        } else {
            snprintf(detail, sizeof(detail), "XQueryTree failed");
        }
        done("what else is on the display", detail);
    }

    step("does a mapped window get an Expose");
    {
        /* The event a client repaints on.
         *
         * A program that draws into an off-screen pixmap and copies the pixmap to
         * its window when told the window is visible has done nothing at all until
         * that event arrives. Mapping a window is the server saying "this is now
         * on screen"; Expose is it saying "this part of it is now on screen". A
         * server that answers the first and not the second produces a window that
         * is present, framed, titled, and empty -- which looks like a drawing
         * failure and is not one.
         *
         * So this asks for the event rather than inferring it from a picture. */
        Window r = RootWindow(dpy, screen);
        Window w = XCreateSimpleWindow(dpy, r, 300, 300, 200, 120, 0, 0, 0x303030);
        char detail[140];
        int saw = 0, n = 0;
        XSelectInput(dpy, w, ExposureMask | StructureNotifyMask);
        XMapWindow(dpy, w);
        XSync(dpy, False);
        for (n = 0; n < 40 && !saw; n++) {
            while (XPending(dpy)) {
                XEvent ev;
                XNextEvent(dpy, &ev);
                if (ev.type == Expose && ev.xexpose.window == w) saw++;
            }
            if (!saw) {
                struct timespec tick = {0, 25 * 1000 * 1000};
                nanosleep(&tick, NULL);
            }
        }
        /* The mask and the map state, from the server, before concluding anything
         * about the event.
         *
         * They are two different questions and they are asked separately on
         * purpose. A window that is not viewable has nothing to be exposed *about*.
         * A window that is viewable and has no mask has no client waiting to be
         * told. A window that is viewable, has the mask, and was not sent the
         * event is a server that computed an exposure and did not deliver it, and
         * only the third of those is interesting. */
        {
            XWindowAttributes wa;
            if (XGetWindowAttributes(dpy, w, &wa)) {
                snprintf(detail, sizeof(detail), "%d Expose events, mask %lx, %s",
                         saw, (unsigned long) wa.your_event_mask,
                         wa.map_state == IsViewable ? "viewable"
                         : (wa.map_state == IsUnviewable ? "unviewable" : "unmapped"));
            } else {
                snprintf(detail, sizeof(detail), "%d Expose events, attributes unavailable",
                         saw);
            }
        }
        done("does a mapped window get an Expose", detail);
        XDestroyWindow(dpy, w);
        XSync(dpy, False);
    }

    step("create and map a window");
    {
        Window root = RootWindow(dpy, screen);
        Window w = XCreateSimpleWindow(dpy, root, 0, 0, 200, 100, 0,
                                       0, 0x202020);
        XMapWindow(dpy, w);
        XSync(dpy, False);
        XDestroyWindow(dpy, w);
        done("create and map a window", "ok");
    }

    XftFontClose(dpy, font);
    FcPatternDestroy(pattern);
    XCloseDisplay(dpy);
    done("all", "ok");
    return 0;
}
