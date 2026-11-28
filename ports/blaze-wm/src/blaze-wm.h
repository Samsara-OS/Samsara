/* SPDX-License-Identifier: GPL-3.0-or-later
 * Copyright (C) 2026 Harsh Nikarsa
 *
 * Blaze window manager -- shared declarations.
 */
#ifndef BLAZE_WM_H
#define BLAZE_WM_H

#include <X11/Xlib.h>
#include <X11/Xft/Xft.h>

#define BLAZE_TITLE_H   24      /* matches Greybird's xfwm4 title assets */
#define BLAZE_BORDER    1       /* frame border */
#define BLAZE_BTN_W     20      /* matches Greybird's xfwm4 button assets */
#define BLAZE_DESKS     4

/* Light Greybird-aligned palette: everything reads as white/grey. */
#define C_FRAME_BG      "#dcdcdc"
#define C_TITLE_ACTIVE  "#e6e6e6"
#define C_TITLE_IDLE    "#cfcfcf"
#define C_TEXT_ACTIVE   "#202020"
#define C_TEXT_IDLE     "#555555"
#define C_BORDER        "#9a9a9a"
#define C_ACCENT        "#7a7a7a"
#define C_CLOSE_HOVER   "#b00020"

typedef struct Client Client;

struct Client {
    Window  win;              /* the application's own window */
    Window  frame;            /* our decoration window */
    Client *next;
    int     x, y, w, h;       /* frame geometry */
    int     save_x, save_y, save_w, save_h;
    int     desk;
    int     viewable;         /* window currently mapped on its desk */
    int     minimized;
    int     maximized;
    int     fullscreen;
    int     dock;             /* _NET_WM_WINDOW_TYPE_DOCK */
    int     skip_taskbar;
    int     ignore_unmap;
    char   *title;            /* UTF-8 title, owned */
    XftDraw *draw;
    Window  title_win;        /* the title bar (a child of frame) */
};

/* blaze-wm.c */
extern Display *dpy;
extern int screen_num;
extern Window root;
extern Client *clients;
extern Client *active_client;
extern int current_desk;
extern Atom atom_net_active, atom_net_client_list, atom_net_current_desk;

void ewmh_update_lists(void);
void ewmh_set_active(Client *c);
void set_desktop(int desk);
void client_activate(Client *c);
void client_close(Client *c);
void client_maximize(Client *c);
void client_minimize(Client *c);
void client_raise(Client *c);
void client_get_title(Client *c);
void apply_desktop(void);
void draw_frame(Client *c, int active);

#endif /* BLAZE_WM_H */
