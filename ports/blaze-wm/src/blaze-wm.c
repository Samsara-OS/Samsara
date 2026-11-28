/* SPDX-License-Identifier: GPL-3.0-or-later
 * Copyright (C) 2026 Harsh Nikarsa
 *
 * Blaze window manager -- a small X11 WM for Samsara.
 *
 * It manages top-level windows with decorated frames, implements the ICCCM
 * and EWMH properties the Blaze Desktop panel needs, and offers keyboard
 * shortcuts for everyday window operations. No D-Bus, no threads, no
 * toolkit: just Xlib, so it runs happily against Xfbdev on this kernel.
 */

#include "blaze-wm.h"

#include <X11/Xatom.h>
#include <X11/Xproto.h>
#include <X11/Xutil.h>
#include <X11/xpm.h>
#include <X11/keysym.h>
#include <X11/cursorfont.h>

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <signal.h>
#include <unistd.h>
#include <errno.h>

Display *dpy;
int screen_num;
Window root;
Client *clients;
Client *active_client;
int current_desk = 0;
Atom atom_net_active, atom_net_client_list, atom_net_current_desk;

/* colours */
static unsigned long col_frame, col_title_active, col_title_idle;
static unsigned long col_text_active, col_text_idle, col_border;
static unsigned long col_accent, col_close_hover;

/* atoms */
static Atom a_wm_state, a_wm_protos, a_wm_delete, a_wm_take_focus;
static Atom a_wm_transient, a_wm_hints, a_wm_name, a_wm_class;
static Atom a_net_supported, a_net_supporting_wm, atom_net_client_list_stacking;
static Atom a_net_num_desks, a_net_desktop_names, a_net_workarea;
static Atom a_net_wm_state, a_net_wm_state_hidden;
static Atom a_net_wm_state_max_h, a_net_wm_state_max_v, a_net_wm_state_full;
static Atom a_net_wm_desktop, a_net_wm_window_type, a_net_wm_type_dock;
static Atom a_net_wm_type_desktop, a_net_wm_type_dialog, a_net_wm_name;
static Atom a_net_close, a_net_active_msg, a_net_current_msg, a_net_moveresize;
static Atom a_utf8;

static XftFont *font_active, *font_idle;
static Window wm_check_win;
static Cursor cursor_move, cursor_default;

/* Greybird xfwm4 artwork, loaded once from /usr/share/themes/Greybird/xfwm4.
 * Using the theme's real title tile and button bitmaps is what makes the
 * decorations look like a Linux desktop rather than a drawn approximation. */
typedef struct { Pixmap pm, mask; int w, h; } DecoPix;
#define DECO_active 0
#define DECO_inactive 1
#define DECO_prelight 2
static DecoPix deco_title[2];
static DecoPix deco_btn[3][3];   /* hide, maximize, close x state */
static GC deco_tile_gc, deco_icon_gc;

/* drag state */
static Client *drag_client;
static int drag_mode;          /* 0 none, 1 move, 2 resize */
static int drag_x, drag_y, drag_ox, drag_oy, drag_ow, drag_oh;

static int done;

/* A window can disappear between the event that made us manage it and the
 * requests that reparent it. Xlib's default handler exits the process on the
 * first such error, which took the whole desktop down. Report and carry on:
 * the next MapRequest or DestroyNotify will settle the window's fate. */
static int ignore_x_error(Display *display, XErrorEvent *ev)
{
    (void)display;
    fprintf(stderr, "blaze-wm: X error %d on request %d ignored\n",
            ev->error_code, ev->request_code);
    return 0;
}

static unsigned long color(const char *name)
{
    XColor c;
    if (!XAllocNamedColor(dpy, DefaultColormap(dpy, screen_num), name, &c, &c)) {
        return BlackPixel(dpy, screen_num);
    }
    return c.pixel;
}

static Atom atom(const char *name) { return XInternAtom(dpy, name, False); }

/* ------------------------------------------------------------------ */
/* EWMH root properties                                                */
/* ------------------------------------------------------------------ */

void ewmh_update_lists(void)
{
    Window *wins = NULL;
    int n = 0, i = 0;
    Client *c;

    for (c = clients; c; c = c->next) {
        if (c->dock || c->skip_taskbar) continue;
        n++;
    }
    if (n) {
        wins = malloc(n * sizeof(Window));
        if (!wins) return;
        for (c = clients; c; c = c->next) {
            if (c->dock || c->skip_taskbar) continue;
            wins[i++] = c->win;
        }
    }
    XChangeProperty(dpy, root, atom_net_client_list, XA_WINDOW, 32,
                    PropModeReplace, (unsigned char *)wins, n);
    XChangeProperty(dpy, root, atom_net_client_list_stacking, XA_WINDOW, 32,
                    PropModeReplace, (unsigned char *)wins, n);
    free(wins);
}

void ewmh_set_active(Client *c)
{
    Window w = c ? c->win : None;
    XChangeProperty(dpy, root, atom_net_active, XA_WINDOW, 32,
                    PropModeReplace, (unsigned char *)&w, 1);
}

static void set_current_desk_prop(void)
{
    long v = current_desk;
    XChangeProperty(dpy, root, atom_net_current_desk, XA_CARDINAL, 32,
                    PropModeReplace, (unsigned char *)&v, 1);
    apply_desktop();
}

/* ------------------------------------------------------------------ */
/* client helpers                                                      */
/* ------------------------------------------------------------------ */

void client_get_title(Client *c)
{
    XTextProperty tp;
    char *newtitle = NULL;

    if (XGetTextProperty(dpy, c->win, &tp, a_net_wm_name)) {
        if (tp.encoding == a_utf8 && tp.value) newtitle = strdup((char *)tp.value);
        if (tp.value) XFree(tp.value);
    }
    if (!newtitle && XGetTextProperty(dpy, c->win, &tp, XA_WM_NAME)) {
        if (tp.value) newtitle = strdup((char *)tp.value);
        if (tp.value) XFree(tp.value);
    }
    if (!newtitle) {
        XClassHint ch = {0};
        if (XGetClassHint(dpy, c->win, &ch) && ch.res_name) {
            newtitle = strdup(ch.res_name);
        }
        if (ch.res_name) XFree(ch.res_name);
        if (ch.res_class) XFree(ch.res_class);
    }
    if (!newtitle) newtitle = strdup("Window");

    if (c->title && strcmp(c->title, newtitle) != 0) {
        free(c->title);
        c->title = newtitle;
        draw_frame(c, active_client == c);
    } else {
        free(newtitle);
    }
}

static Client *find_client(Window w)
{
    Client *c;
    for (c = clients; c; c = c->next) {
        if (c->win == w || c->frame == w || c->title_win == w) return c;
    }
    return NULL;
}

void client_raise(Client *c)
{
    Client *d;
    if (c) XRaiseWindow(dpy, c->frame);
    /* Docks stay above managed windows: the panel is part of the screen,
     * not one window among many. Raising them last is enough because X
     * stacking is relative to the sibling order on the root. */
    for (d = clients; d; d = d->next) {
        if (d->dock) XRaiseWindow(dpy, d->frame);
    }
}

void client_activate(Client *c)
{
    if (!c || c->dock) return;
    if (c->desk != current_desk) set_desktop(c->desk);
    if (c->minimized) client_minimize(c); /* toggles back */
    active_client = c;
    ewmh_set_active(c);
    client_raise(c);
    draw_frame(c, 1);
    XSetInputFocus(dpy, c->win, RevertToParent, CurrentTime);
    XChangeProperty(dpy, c->win, a_wm_state, a_wm_state, 32,
                    PropModeReplace, (unsigned char *)(long[]){NormalState}, 1);
    ewmh_update_lists();
}

static void clear_active(Client *c)
{
    if (!c || active_client != c) return;
    draw_frame(c, 0);
    active_client = NULL;
    ewmh_set_active(NULL);
}

void client_close(Client *c)
{
    if (!c) return;
    XEvent ev;
    ev.type = ClientMessage;
    ev.xclient.window = c->win;
    ev.xclient.message_type = a_wm_protos;
    ev.xclient.format = 32;
    ev.xclient.data.l[0] = (long)a_wm_delete;
    ev.xclient.data.l[1] = CurrentTime;
    if (!XSendEvent(dpy, c->win, False, NoEventMask, &ev)) {
        XKillClient(dpy, c->win);
    }
}

void client_maximize(Client *c)
{
    if (!c || c->dock) return;
    if (c->maximized) {
        XMoveResizeWindow(dpy, c->frame, c->save_x, c->save_y, c->save_w, c->save_h);
        XMoveResizeWindow(dpy, c->win, BLAZE_BORDER, BLAZE_BORDER + BLAZE_TITLE_H,
                          c->save_w - 2 * BLAZE_BORDER,
                          c->save_h - BLAZE_BORDER - BLAZE_TITLE_H - BLAZE_BORDER);
        c->x = c->save_x; c->y = c->save_y;
        c->w = c->save_w; c->h = c->save_h;
        c->maximized = 0;
    } else {
        c->save_x = c->x; c->save_y = c->y;
        c->save_w = c->w; c->save_h = c->h;
        int sw = DisplayWidth(dpy, screen_num);
        int sh = DisplayHeight(dpy, screen_num);
        XMoveResizeWindow(dpy, c->frame, 0, 0, sw, sh);
        XMoveResizeWindow(dpy, c->win, BLAZE_BORDER, BLAZE_BORDER + BLAZE_TITLE_H,
                          sw - 2 * BLAZE_BORDER,
                          sh - BLAZE_BORDER - BLAZE_TITLE_H - BLAZE_BORDER);
        c->x = 0; c->y = 0; c->w = sw; c->h = sh;
        c->maximized = 1;
    }
    long s1 = 0, s2 = 0;
    if (c->maximized) { s1 = (long)a_net_wm_state_max_h; s2 = (long)a_net_wm_state_max_v; }
    XChangeProperty(dpy, c->win, a_net_wm_state, XA_ATOM, 32, PropModeReplace,
                    (unsigned char *)(long[]){s1, s2}, c->maximized ? 2 : 0);
    draw_frame(c, active_client == c);
}

void client_minimize(Client *c)
{
    if (!c || c->dock) return;
    if (c->minimized) {
        c->minimized = 0;
        XMapWindow(dpy, c->frame);
        XMapWindow(dpy, c->win);
        XChangeProperty(dpy, c->win, a_wm_state, a_wm_state, 32, PropModeReplace,
                        (unsigned char *)(long[]){NormalState}, 1);
        long none = 0;
        XChangeProperty(dpy, c->win, a_net_wm_state, XA_ATOM, 32, PropModeReplace,
                        (unsigned char *)&none, 0);
    } else {
        c->minimized = 1;
        c->ignore_unmap++;
        XUnmapWindow(dpy, c->win);
        XUnmapWindow(dpy, c->frame);
        XChangeProperty(dpy, c->win, a_wm_state, a_wm_state, 32, PropModeReplace,
                        (unsigned char *)(long[]){IconicState}, 1);
        XChangeProperty(dpy, c->win, a_net_wm_state, XA_ATOM, 32, PropModeReplace,
                        (unsigned char *)&(long){a_net_wm_state_hidden}, 1);
        clear_active(c);
    }
    ewmh_update_lists();
}

/* ------------------------------------------------------------------ */
/* desktops                                                            */
/* ------------------------------------------------------------------ */

void apply_desktop(void)
{
    Client *c;
    for (c = clients; c; c = c->next) {
        if (c->dock || c->minimized) continue;
        if (c->desk == current_desk) XMapWindow(dpy, c->frame);
        else {
            c->ignore_unmap++;
            XUnmapWindow(dpy, c->frame);
        }
    }
}

void set_desktop(int desk)
{
    if (desk < 0 || desk >= BLAZE_DESKS) return;
    if (desk == current_desk) return;
    clear_active(active_client);
    current_desk = desk;
    set_current_desk_prop();
}

/* ------------------------------------------------------------------ */
/* decorations                                                         */
/* ------------------------------------------------------------------ */

static DecoPix load_xpm(const char *name)
{
    DecoPix d = {None, None, 0, 0};
    char path[256];
    XpmAttributes attr;
    snprintf(path, sizeof(path), "/usr/share/themes/Greybird-dark/xfwm4/%s.xpm", name);
    memset(&attr, 0, sizeof(attr));
    attr.valuemask = 0;
    if (XpmReadFileToPixmap(dpy, root, path, &d.pm, &d.mask, &attr) == Success) {
        /* Ask the pixmap itself for its size rather than trusting which
         * fields libXpm filled in for a zero valuemask. */
        Window rroot;
        int rx, ry;
        unsigned int w, h, border, depth;
        if (XGetGeometry(dpy, d.pm, &rroot, &rx, &ry, &w, &h,
                         &border, &depth)) {
            d.w = (int)w;
            d.h = (int)h;
        }
    } else {
        d.pm = None;
    }
    return d;
}

static void load_decorations(void)
{
    deco_title[DECO_active] = load_xpm("title-2-active");
    deco_title[DECO_inactive] = load_xpm("title-2-inactive");
    static const char *names[3] = {"hide", "maximize", "close"};
    static const char *states[3] = {"active", "inactive", "prelight"};
    for (int b = 0; b < 3; b++) {
        for (int s = 0; s < 3; s++) {
            char name[64];
            snprintf(name, sizeof(name), "%s-%s", names[b], states[s]);
            deco_btn[b][s] = load_xpm(name);
        }
    }
    deco_tile_gc = XCreateGC(dpy, root, 0, NULL);
    deco_icon_gc = XCreateGC(dpy, root, 0, NULL);
    XSetFillStyle(dpy, deco_tile_gc, FillTiled);
}

void draw_frame(Client *c, int active)
{
    if (!c || !c->title_win) return;
    int bw = c->w - 2 * BLAZE_BORDER;
    int state = active ? DECO_active : DECO_inactive;

    XSetWindowBackground(dpy, c->frame, col_border);
    XSetWindowBackground(dpy, c->title_win, col_title_idle);
    XClearWindow(dpy, c->frame);
    XClearWindow(dpy, c->title_win);

    if (deco_title[state].pm != None) {
        /* Greybird's title tile is a two-pixel-wide vertical gradient. */
        XSetTile(dpy, deco_tile_gc, deco_title[state].pm);
        XFillRectangle(dpy, c->title_win, deco_tile_gc,
                       0, 0, bw, BLAZE_TITLE_H);
    } else {
        XSetWindowBackground(dpy, c->title_win,
                             active ? col_title_active : col_title_idle);
        XClearWindow(dpy, c->title_win);
    }

    /* Title text in Greybird's own colours. */
    XftFont *font = active ? font_active : font_idle;
    if (c->draw && font && c->title) {
        XftColor fc;
        XftColorAllocName(dpy, DefaultVisual(dpy, screen_num),
                          DefaultColormap(dpy, screen_num),
                          active ? "#686868" : "#bbbbbb", &fc);
        XftDrawStringUtf8(c->draw, &fc, font, 8, BLAZE_TITLE_H - 7,
                          (const XftChar8 *)c->title, strlen(c->title));
        XftColorFree(dpy, DefaultVisual(dpy, screen_num),
                     DefaultColormap(dpy, screen_num), &fc);
    }

    /* Buttons, right to left: minimize, maximize, close. Draw them with
     * clean X primitives; the theme's XPM buttons render as opaque squares
     * on this server because libXpm returns no usable clip mask here. */
    int xclose = bw - BLAZE_BTN_W;
    int xmax = xclose - BLAZE_BTN_W;
    int xmin = xmax - BLAZE_BTN_W;
    int xs[3] = {xmin, xmax, xclose};
    for (int b = 0; b < 3; b++) {
        int x = xs[b];
        XSetForeground(dpy, deco_icon_gc, col_frame);
        XFillRectangle(dpy, c->title_win, deco_icon_gc,
                       x + 1, 3, BLAZE_BTN_W - 3, BLAZE_TITLE_H - 6);
        XSetForeground(dpy, deco_icon_gc, col_border);
        XDrawRectangle(dpy, c->title_win, deco_icon_gc,
                       x + 1, 3, BLAZE_BTN_W - 3, BLAZE_TITLE_H - 6);
        XSetForeground(dpy, deco_icon_gc,
                       b == 2 ? col_close_hover : col_text_active);
        if (b == 0) {  /* minimize */
            XFillRectangle(dpy, c->title_win, deco_icon_gc,
                           x + 5, 14, BLAZE_BTN_W - 11, 2);
        } else if (b == 1) {  /* maximize */
            XDrawRectangle(dpy, c->title_win, deco_icon_gc,
                           x + 5, 8, BLAZE_BTN_W - 11, BLAZE_TITLE_H - 16);
        } else {  /* close */
            XDrawLine(dpy, c->title_win, deco_icon_gc,
                      x + 6, 9, x + BLAZE_BTN_W - 7, BLAZE_TITLE_H - 9);
            XDrawLine(dpy, c->title_win, deco_icon_gc,
                      x + BLAZE_BTN_W - 7, 9, x + 6, BLAZE_TITLE_H - 9);
        }
    }
    XFlush(dpy);
}

/* ------------------------------------------------------------------ */
/* manage / unmanage                                                   */
/* ------------------------------------------------------------------ */

static int is_dock_or_desktop(Window w)
{
    Atom type;
    int fmt;
    unsigned long n, left;
    unsigned char *data = NULL;
    if (XGetWindowProperty(dpy, w, a_net_wm_window_type, 0, 4, False, XA_ATOM,
                           &type, &fmt, &n, &left, &data) == Success && data) {
        Atom *a = (Atom *)data;
        unsigned long i;
        int dock = 0;
        for (i = 0; i < n; i++) {
            if (a[i] == a_net_wm_type_dock || a[i] == a_net_wm_type_desktop) dock = 1;
        }
        XFree(data);
        return dock;
    }
    return 0;
}

static void manage(Window w)
{
    if (find_client(w) || w == wm_check_win || w == root) return;
    XWindowAttributes attr;
    if (XGetWindowAttributes(dpy, w, &attr) == 0 || attr.override_redirect) return;
    /* MapRequest is only delivered for direct children of the root, and the
     * startup adoption walks the root's children, so top-level windows are
     * already guaranteed here. The guards above keep our own windows out. */

    Client *c = calloc(1, sizeof(Client));
    if (!c) return;
    c->win = w;
    c->x = attr.x; c->y = attr.y;
    c->w = attr.width + 2 * BLAZE_BORDER;
    c->h = attr.height + BLAZE_BORDER + BLAZE_TITLE_H + BLAZE_BORDER;
    c->save_x = c->x; c->save_y = c->y;
    c->save_w = c->w; c->save_h = c->h;
    c->desk = current_desk;

    c->dock = is_dock_or_desktop(w);
    if (c->dock) {
        /* Docks are not decorated: a title bar here would push the panel
         * below the bottom edge of the screen. */
        c->w = attr.width;
        c->h = attr.height;
        c->save_w = c->w; c->save_h = c->h;
    }
    Atom type; int fmt; unsigned long n, left; unsigned char *data = NULL;
    if (XGetWindowProperty(dpy, w, a_net_wm_desktop, 0, 1, False, XA_CARDINAL,
                           &type, &fmt, &n, &left, &data) == Success && data && n) {
        long d = (long)*(long *)data;
        if (d >= 0 && d < BLAZE_DESKS) c->desk = d;
        XFree(data);
    }

    if (c->dock) {
        /* Keep the client where GTK put it (bottom of the screen) and just
         * watch its properties. No frame, no reparent, no extra title. */
        c->frame = w;
        c->title_win = None;
        c->draw = NULL;
        XSelectInput(dpy, w, PropertyChangeMask | StructureNotifyMask);
        XMapWindow(dpy, w);
    } else {
        XSetWindowAttributes frameattr;
        frameattr.background_pixel = col_frame;
        frameattr.border_pixel = col_border;
        frameattr.event_mask = SubstructureRedirectMask | SubstructureNotifyMask |
                               ButtonPressMask | ButtonReleaseMask | ExposureMask |
                               PointerMotionMask;
        c->frame = XCreateWindow(dpy, root, c->x, c->y, c->w, c->h, 0,
                                 CopyFromParent, InputOutput, CopyFromParent,
                                 CWBackPixel | CWBorderPixel | CWEventMask,
                                 &frameattr);
        c->title_win = XCreateWindow(dpy, c->frame, BLAZE_BORDER, BLAZE_BORDER,
                                     c->w - 2 * BLAZE_BORDER, BLAZE_TITLE_H, 0,
                                     CopyFromParent, InputOutput, CopyFromParent,
                                     CWBackPixel | CWEventMask, &frameattr);
        XSelectInput(dpy, c->title_win,
                     ExposureMask | ButtonPressMask | ButtonReleaseMask);
        c->draw = XftDrawCreate(dpy, c->title_win,
                                DefaultVisual(dpy, screen_num),
                                DefaultColormap(dpy, screen_num));
        /* XCreateWindow leaves children unmapped. Without this the frame had
         * a blank bar, no title or buttons, and no clicks to drag with. */
        XMapWindow(dpy, c->title_win);
        /* No XAddToSaveSet: ChangeSaveSet rejects windows that are already
         * reparented or on their way out with BadMatch, which killed the WM.
         * The save set is only a restart convenience, not a requirement. */
        XReparentWindow(dpy, w, c->frame, BLAZE_BORDER,
                        BLAZE_BORDER + BLAZE_TITLE_H);
        XResizeWindow(dpy, w, c->w - 2 * BLAZE_BORDER,
                      c->h - BLAZE_BORDER - BLAZE_TITLE_H - BLAZE_BORDER);
        XSelectInput(dpy, w, PropertyChangeMask | StructureNotifyMask);
        XMapWindow(dpy, c->frame);
        if (c->desk == current_desk) XMapWindow(dpy, w);
    }

    c->next = clients;
    clients = c;

    long state = NormalState;
    XChangeProperty(dpy, w, a_wm_state, a_wm_state, 32, PropModeReplace,
                    (unsigned char *)&state, 1);
    long d = c->desk;
    XChangeProperty(dpy, w, a_net_wm_desktop, XA_CARDINAL, 32, PropModeReplace,
                    (unsigned char *)&d, 1);
    client_get_title(c);
    if (!c->dock) draw_frame(c, 0);
    ewmh_update_lists();
}

static void unmanage(Client *c)
{
    Client **p;
    clear_active(c);
    for (p = &clients; *p; p = &(*p)->next) {
        if (*p == c) { *p = c->next; break; }
    }
    if (c->draw) XftDrawDestroy(c->draw);
    /* A dock's frame is its own client window; destroying it here would
     * kill the panel rather than clean up a decoration. */
    if (!c->dock) {
        XDestroyWindow(dpy, c->title_win);
        XDestroyWindow(dpy, c->frame);
    }
    free(c->title);
    free(c);
    ewmh_update_lists();
}

/* ------------------------------------------------------------------ */
/* keyboard                                                            */
/* ------------------------------------------------------------------ */

static void grab_keys(void)
{
    KeyCode k;
    struct { KeySym sym; unsigned int mod; } keys[] = {
        { XK_F4, Mod1Mask }, { XK_F7, Mod1Mask }, { XK_F8, Mod1Mask },
        { XK_F10, Mod1Mask }, { XK_F11, Mod1Mask }, { XK_Tab, Mod1Mask },
        { XK_Escape, Mod1Mask }, { XK_space, Mod1Mask },
        { XK_1, Mod4Mask }, { XK_2, Mod4Mask }, { XK_3, Mod4Mask },
        { XK_4, Mod4Mask }, { XK_L, Mod1Mask | ControlMask },
    };
    unsigned int i;
    for (i = 0; i < sizeof(keys) / sizeof(keys[0]); i++) {
        k = XKeysymToKeycode(dpy, keys[i].sym);
        if (k) XGrabKey(dpy, k, keys[i].mod, root, True,
                        GrabModeAsync, GrabModeAsync);
    }
}

static void cycle_windows(void)
{
    Client *start = active_client, *c;
    if (!clients) return;
    c = start ? start->next : clients;
    if (!c) c = clients;
    while (c && (c->dock || c->minimized || c->desk != current_desk)) c = c->next;
    if (!c) {
        c = clients;
        while (c && (c->dock || c->minimized || c->desk != current_desk)) c = c->next;
    }
    (void)start;
    if (c) client_activate(c);
}

static void handle_key(XKeyEvent *ev)
{
    KeySym ks = XLookupKeysym(ev, 0);
    unsigned int mod = ev->state & (Mod1Mask | Mod4Mask | ControlMask);

    if (mod == (Mod1Mask | ControlMask) && ks == XK_L) {
        if (active_client) client_minimize(active_client);
        return;
    }
    if (mod == Mod4Mask && ks >= XK_1 && ks <= XK_4) {
        set_desktop((int)(ks - XK_1));
        return;
    }
    if (mod != Mod1Mask) return;
    switch (ks) {
    case XK_F4:   if (active_client) client_close(active_client); break;
    case XK_F10:  if (active_client) client_maximize(active_client); break;
    case XK_F11:  if (active_client) { client_maximize(active_client); } break;
    case XK_Tab:  cycle_windows(); break;
    case XK_Escape: cycle_windows(); break;
    case XK_F7:
    case XK_space:
    case XK_F8: {
        Client *c = active_client;
        if (!c) break;
        /* Initialise the same state the title-bar drag uses. Without this
         * the first MotionNotify applies a delta against stale coordinates
         * and the window jumps to an unrelated position. */
        {
            Window win;
            int rx, ry, wx, wy;
            unsigned int mask;
            XQueryPointer(dpy, root, &win, &win, &rx, &ry, &wx, &wy, &mask);
            drag_x = rx; drag_y = ry;
        }
        drag_ox = c->x; drag_oy = c->y;
        drag_ow = c->w; drag_oh = c->h;
        drag_client = c;
        drag_mode = (ks == XK_F8) ? 2 : 1;
        XGrabPointer(dpy, root, False, ButtonMotionMask | ButtonReleaseMask,
                     GrabModeAsync, GrabModeAsync, None, cursor_move, CurrentTime);
        break;
    }
    default: break;
    }
}

/* ------------------------------------------------------------------ */
/* events                                                              */
/* ------------------------------------------------------------------ */

static void handle_button(XButtonEvent *ev)
{
    Client *c = find_client(ev->window);
    if (!c) {
        if (ev->type == ButtonPress && ev->window == root) {
            clear_active(active_client);
        }
        return;
    }
    client_raise(c);
    client_activate(c);

    if (ev->type == ButtonPress && ev->window == c->title_win) {
        int bw = c->w - 2 * BLAZE_BORDER;
        int xclose = bw - BLAZE_BTN_W;
        int xmax = xclose - BLAZE_BTN_W;
        int xmin = xmax - BLAZE_BTN_W;
        int lx = ev->x;
        if (lx >= xclose) { client_close(c); return; }
        if (lx >= xmax) { client_maximize(c); return; }
        if (lx >= xmin) { client_minimize(c); return; }
        drag_client = c; drag_mode = 1;
        drag_x = ev->x_root; drag_y = ev->y_root;
        drag_ox = c->x; drag_oy = c->y;
        XGrabPointer(dpy, root, False, ButtonMotionMask | ButtonReleaseMask,
                     GrabModeAsync, GrabModeAsync, None, cursor_move, ev->time);
    }
}

static void handle_motion(XMotionEvent *ev)
{
    if (!drag_client) return;
    int dx = ev->x_root - drag_x;
    int dy = ev->y_root - drag_y;
    if (drag_mode == 1) {
        XMoveWindow(dpy, drag_client->frame, drag_ox + dx, drag_oy + dy);
        drag_client->x = drag_ox + dx;
        drag_client->y = drag_oy + dy;
    } else if (drag_mode == 2) {
        int nw = drag_ow + dx, nh = drag_oh + dy;
        if (nw < 120) nw = 120;
        if (nh < 80) nh = 80;
        XResizeWindow(dpy, drag_client->frame, nw, nh);
        XResizeWindow(dpy, drag_client->win, nw - 2 * BLAZE_BORDER,
                      nh - BLAZE_BORDER - BLAZE_TITLE_H - BLAZE_BORDER);
        drag_client->w = nw; drag_client->h = nh;
    }
}

static void handle_client_message(XClientMessageEvent *ev)
{
    Client *c = find_client(ev->window);
    if (ev->message_type == a_net_active_msg) {
        if (c) client_activate(c);
        return;
    }
    if (ev->message_type == a_net_current_msg) {
        set_desktop((int)ev->data.l[0]);
        return;
    }
    if (ev->message_type == a_net_close && c) {
        client_close(c);
        return;
    }
    if (ev->message_type == a_wm_state && c) {
        if (ev->data.l[0] == IconicState) client_minimize(c);
        else if (ev->data.l[0] == NormalState && c->minimized) client_minimize(c);
        return;
    }
    if (ev->message_type == a_net_wm_state && c) {
        int want_max = 0;
        long a1 = ev->data.l[1], a2 = ev->data.l[2];
        if (a1 == (long)a_net_wm_state_max_h || a2 == (long)a_net_wm_state_max_h) want_max = 1;
        if (a1 == (long)a_net_wm_state_hidden || a2 == (long)a_net_wm_state_hidden) {
            client_minimize(c);
            return;
        }
        if (want_max && !c->maximized) client_maximize(c);
        return;
    }
}

static void event_loop(void)
{
    XEvent ev;
    while (!done) {
        XNextEvent(dpy, &ev);
        switch (ev.type) {
        case MapRequest:
            manage(ev.xmaprequest.window);
            break;
        case UnmapNotify: {
            Client *c = find_client(ev.xunmap.window);
            if (c && c->win == ev.xunmap.window) {
                if (c->ignore_unmap > 0) { c->ignore_unmap--; break; }
                unmanage(c);
            }
            break;
        }
        case DestroyNotify: {
            Client *c = find_client(ev.xdestroywindow.window);
            if (c && c->win == ev.xdestroywindow.window) unmanage(c);
            break;
        }
        case ConfigureRequest: {
            XConfigureRequestEvent *cr = &ev.xconfigurerequest;
            Client *c = find_client(cr->window);
            if (!c) {
                XWindowChanges wc;
                wc.x = cr->x; wc.y = cr->y;
                wc.width = cr->width; wc.height = cr->height;
                wc.border_width = cr->border_width;
                wc.sibling = cr->above; wc.stack_mode = cr->detail;
                XConfigureWindow(dpy, cr->window, cr->value_mask, &wc);
            } else {
                XWindowChanges wc;
                wc.x = BLAZE_BORDER;
                wc.y = BLAZE_BORDER + BLAZE_TITLE_H;
                wc.width = c->w - 2 * BLAZE_BORDER;
                wc.height = c->h - BLAZE_BORDER - BLAZE_TITLE_H - BLAZE_BORDER;
                XConfigureWindow(dpy, c->win, CWX | CWY | CWWidth | CWHeight, &wc);
            }
            break;
        }
        case ButtonPress:
        case ButtonRelease:
            handle_button(&ev.xbutton);
            break;
        case MotionNotify:
            handle_motion(&ev.xmotion);
            break;
        case KeyPress:
            handle_key(&ev.xkey);
            break;
        case Expose: {
            Client *c = find_client(ev.xexpose.window);
            if (c) draw_frame(c, active_client == c);
            break;
        }
        case PropertyNotify: {
            Client *c = find_client(ev.xproperty.window);
            if (c && (ev.xproperty.atom == a_net_wm_name ||
                      ev.xproperty.atom == XA_WM_NAME)) {
                client_get_title(c);
            }
            break;
        }
        case ClientMessage:
            handle_client_message(&ev.xclient);
            break;
        case MappingNotify:
            XRefreshKeyboardMapping(&ev.xmapping);
            grab_keys();
            break;
        default:
            break;
        }
        if (drag_client && ev.type == ButtonRelease) {
            XUngrabPointer(dpy, CurrentTime);
            drag_client = NULL; drag_mode = 0;
        }
    }
}

/* ------------------------------------------------------------------ */
/* init / cleanup                                                      */
/* ------------------------------------------------------------------ */

static void setup_atoms(void)
{
    a_wm_state = atom("WM_STATE");
    a_wm_protos = atom("WM_PROTOCOLS");
    a_wm_delete = atom("WM_DELETE_WINDOW");
    a_wm_take_focus = atom("WM_TAKE_FOCUS");
    a_wm_transient = atom("WM_TRANSIENT_FOR");
    a_wm_hints = atom("WM_HINTS");
    a_wm_name = atom("WM_NAME");
    a_wm_class = atom("WM_CLASS");
    a_net_supported = atom("_NET_SUPPORTED");
    a_net_supporting_wm = atom("_NET_SUPPORTING_WM_CHECK");
    atom_net_client_list = atom("_NET_CLIENT_LIST");
    atom_net_client_list_stacking = atom("_NET_CLIENT_LIST_STACKING");
    atom_net_active = atom("_NET_ACTIVE_WINDOW");
    a_net_num_desks = atom("_NET_NUMBER_OF_DESKTOPS");
    atom_net_current_desk = atom("_NET_CURRENT_DESKTOP");
    a_net_desktop_names = atom("_NET_DESKTOP_NAMES");
    a_net_workarea = atom("_NET_WORKAREA");
    a_net_wm_state = atom("_NET_WM_STATE");
    a_net_wm_state_hidden = atom("_NET_WM_STATE_HIDDEN");
    a_net_wm_state_max_h = atom("_NET_WM_STATE_MAXIMIZED_HORZ");
    a_net_wm_state_max_v = atom("_NET_WM_STATE_MAXIMIZED_VERT");
    a_net_wm_state_full = atom("_NET_WM_STATE_FULLSCREEN");
    a_net_wm_desktop = atom("_NET_WM_DESKTOP");
    a_net_wm_window_type = atom("_NET_WM_WINDOW_TYPE");
    a_net_wm_type_dock = atom("_NET_WM_WINDOW_TYPE_DOCK");
    a_net_wm_type_desktop = atom("_NET_WM_WINDOW_TYPE_DESKTOP");
    a_net_wm_type_dialog = atom("_NET_WM_WINDOW_TYPE_DIALOG");
    a_net_wm_name = atom("_NET_WM_NAME");
    a_net_close = atom("_NET_CLOSE_WINDOW");
    a_net_active_msg = atom("_NET_ACTIVE_WINDOW");
    a_net_current_msg = atom("_NET_CURRENT_DESKTOP");
    a_net_moveresize = atom("_NET_WM_MOVERESIZE");
    a_utf8 = atom("UTF8_STRING");
}

static void setup_ewmh(void)
{
    Atom supported[] = {
        a_net_supported, a_net_supporting_wm, atom_net_client_list,
        atom_net_client_list_stacking, atom_net_active, a_net_num_desks,
        atom_net_current_desk, a_net_desktop_names, a_net_workarea,
        a_net_wm_state, a_net_wm_state_hidden, a_net_wm_state_max_h,
        a_net_wm_state_max_v, a_net_wm_state_full, a_net_wm_desktop,
        a_net_wm_window_type, a_net_close, a_net_moveresize,
    };
    XChangeProperty(dpy, root, a_net_supported, XA_ATOM, 32, PropModeReplace,
                    (unsigned char *)supported, sizeof(supported) / sizeof(Atom));

    wm_check_win = XCreateSimpleWindow(dpy, root, -1, -1, 1, 1, 0, 0, 0);
    XChangeProperty(dpy, wm_check_win, a_net_supporting_wm, XA_WINDOW, 32,
                    PropModeReplace, (unsigned char *)&wm_check_win, 1);
    XChangeProperty(dpy, root, a_net_supporting_wm, XA_WINDOW, 32,
                    PropModeReplace, (unsigned char *)&wm_check_win, 1);
    XChangeProperty(dpy, wm_check_win, a_net_wm_name, a_utf8, 8, PropModeReplace,
                    (unsigned char *)"Blaze WM", 8);

    long n = BLAZE_DESKS;
    XChangeProperty(dpy, root, a_net_num_desks, XA_CARDINAL, 32, PropModeReplace,
                    (unsigned char *)&n, 1);

    /* desktop names, one NUL-terminated string per desktop */
    char names[64] = "Desktop 1\0Desktop 2\0Desktop 3\0Desktop 4\0";
    XChangeProperty(dpy, root, a_net_desktop_names, a_utf8, 8, PropModeReplace,
                    (unsigned char *)names, (int)strlen(names) + 1);

    long work[4 * BLAZE_DESKS];
    int i;
    for (i = 0; i < BLAZE_DESKS; i++) {
        work[i * 4 + 0] = 0;
        work[i * 4 + 1] = 0;
        work[i * 4 + 2] = DisplayWidth(dpy, screen_num);
        work[i * 4 + 3] = DisplayHeight(dpy, screen_num);
    }
    XChangeProperty(dpy, root, a_net_workarea, XA_CARDINAL, 32, PropModeReplace,
                    (unsigned char *)work, 4 * BLAZE_DESKS);
    set_current_desk_prop();
}

static void on_signal(int sig) { (void)sig; done = 1; }

int main(int argc, char **argv)
{
    (void)argc; (void)argv;
    dpy = XOpenDisplay(NULL);
    if (!dpy) {
        fprintf(stderr, "blaze-wm: cannot open display\n");
        return 1;
    }
    XSetErrorHandler(ignore_x_error);
    screen_num = DefaultScreen(dpy);
    root = RootWindow(dpy, screen_num);

    signal(SIGTERM, on_signal);
    signal(SIGINT, on_signal);

    col_frame = color(C_FRAME_BG);
    col_title_active = color(C_TITLE_ACTIVE);
    col_title_idle = color(C_TITLE_IDLE);
    col_text_active = color(C_TEXT_ACTIVE);
    col_text_idle = color(C_TEXT_IDLE);
    col_border = color(C_BORDER);
    col_accent = color(C_ACCENT);
    col_close_hover = color(C_CLOSE_HOVER);
    (void)col_accent;

    font_active = XftFontOpenName(dpy, screen_num, "sans:bold:pixelsize=12");
    font_idle = XftFontOpenName(dpy, screen_num, "sans:pixelsize=12");
    if (!font_active) font_active = XftFontOpenName(dpy, screen_num, "monospace-12");
    if (!font_idle) font_idle = font_active;

    cursor_move = XCreateFontCursor(dpy, XC_fleur);
    cursor_default = XCreateFontCursor(dpy, XC_left_ptr);
    XDefineCursor(dpy, root, cursor_default);

    load_decorations();
    setup_atoms();
    XSelectInput(dpy, root, SubstructureRedirectMask | SubstructureNotifyMask |
                            KeyPressMask | PropertyChangeMask);
    setup_ewmh();
    grab_keys();

    /* adopt windows that were mapped before the WM started */
    {
        Window parent, *kids = NULL;
        unsigned int nk = 0, i;
        if (XQueryTree(dpy, root, &root, &parent, &kids, &nk) && kids) {
            for (i = 0; i < nk; i++) manage(kids[i]);
            XFree(kids);
        }
    }

    fprintf(stderr, "blaze-wm: managing display, %d desktops\n", BLAZE_DESKS);
    event_loop();

    XCloseDisplay(dpy);
    return 0;
}
