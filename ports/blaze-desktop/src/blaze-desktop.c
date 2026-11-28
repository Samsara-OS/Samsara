/* SPDX-License-Identifier: GPL-3.0-or-later
 * Copyright (C) 2026 Harsh Nikarsa
 *
 * Blaze Desktop -- the Samsara desktop shell.
 *
 * One GTK 3 program provides the panel, the applications menu and the
 * wallpaper manager. It talks to Blaze window manager entirely through X11
 * EWMH root properties and ClientMessages: no D-Bus, no session daemon and
 * no threads. That is what makes it work on this kernel.
 */

#include <gtk/gtk.h>
#include <gdk/gdkx.h>
#include <gdk/gdkcairo.h>

#include <X11/Xlib.h>
#include <X11/Xatom.h>
#include <cairo/cairo-xlib.h>

#include <dirent.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/wait.h>

#define PANEL_H       34
#define DESKTOPS      4
#define WALL_DIR      "/usr/share/backgrounds/blaze"
#define PREF_REL      ".config/blaze/wallpaper"

static Display *dpy;
static int screen_num;
static Window root;

static Atom a_client_list, a_active, a_current_desk, a_num_desks;
static Atom a_net_name, a_wm_name, a_window_type, a_utf8, a_atom;
static Atom a_net_icon;
static Atom a_active_msg, a_current_msg, a_dock_type;
static Atom a_cardinal, a_window, a_root_pmap, a_eset_pmap;

static GtkWidget *panel_window;
static GtkWidget *task_box;
static GtkWidget *pager_box;
static GtkWidget *clock_label;
static GtkWidget *menu_button;
static GtkMenu *app_menu;
static GtkMenu *wall_menu;

static Window *task_wins;
static int task_count;
static GtkWidget **task_buttons;
static int task_buttons_n;
static Window active_win;
static int current_desk = -1;

static Pixmap wall_pixmap;
static char *wallpaper_path;          /* NULL means the drawn default */
static GtkWidget *wall_default_item;
static Window panel_xid;
static int menu_attached;
static GtkIconTheme *icon_theme;

static GtkWidget *icon_button(const char *label, const char *icon,
                              const char *tip, GCallback cb, gpointer data);
static GtkWidget *menu_item(const char *label, const char *icon);

/* ------------------------------------------------------------------ */
/* X11 helpers                                                         */
/* ------------------------------------------------------------------ */

static void init_atoms(void)
{
    a_client_list = XInternAtom(dpy, "_NET_CLIENT_LIST", False);
    a_active = XInternAtom(dpy, "_NET_ACTIVE_WINDOW", False);
    a_current_desk = XInternAtom(dpy, "_NET_CURRENT_DESKTOP", False);
    a_num_desks = XInternAtom(dpy, "_NET_NUMBER_OF_DESKTOPS", False);
    a_net_name = XInternAtom(dpy, "_NET_WM_NAME", False);
    a_wm_name = XInternAtom(dpy, "WM_NAME", False);
    a_window_type = XInternAtom(dpy, "_NET_WM_WINDOW_TYPE", False);
    a_utf8 = XInternAtom(dpy, "UTF8_STRING", False);
    a_atom = XInternAtom(dpy, "ATOM", False);
    a_cardinal = XInternAtom(dpy, "CARDINAL", False);
    a_window = XInternAtom(dpy, "WINDOW", False);
    a_dock_type = XInternAtom(dpy, "_NET_WM_WINDOW_TYPE_DOCK", False);
    a_active_msg = XInternAtom(dpy, "_NET_ACTIVE_WINDOW", False);
    a_current_msg = XInternAtom(dpy, "_NET_CURRENT_DESKTOP", False);
    a_root_pmap = XInternAtom(dpy, "_XROOTPMAP_ID", False);
    a_eset_pmap = XInternAtom(dpy, "ESETROOT_PMAP_ID", False);
    a_net_icon = XInternAtom(dpy, "_NET_WM_ICON", False);
}

/* Poll reads root properties that name windows which may have been destroyed
 * a moment earlier. GDK's default X error handler exits the process on the
 * resulting BadWindow; ignore just that error and keep the panel alive. */
static int blaze_x_error(Display *display, XErrorEvent *ev)
{
    (void)display;
    if (ev->error_code != BadWindow)
        fprintf(stderr, "blaze-desktop: X error %d (request %d)\n",
                ev->error_code, ev->request_code);
    return 0;
}

static long root_cardinal(Atom atom, long fallback)
{
    Atom type;
    int fmt;
    unsigned long n, left;
    unsigned char *data = NULL;
    long val = fallback;

    if (XGetWindowProperty(dpy, root, atom, 0, 1, False, a_cardinal,
                           &type, &fmt, &n, &left, &data) == Success &&
        data && n >= 1) {
        val = ((long *)data)[0];
        XFree(data);
    }
    return val;
}

static Window *read_client_list(int *count)
{
    Atom type;
    int fmt;
    unsigned long n, left;
    unsigned char *data = NULL;

    *count = 0;
    if (XGetWindowProperty(dpy, root, a_client_list, 0, 256, False, a_window,
                           &type, &fmt, &n, &left, &data) != Success ||
        !data || n == 0) {
        if (data) XFree(data);
        return NULL;
    }
    Window *out = malloc(n * sizeof(Window));
    if (out) {
        memcpy(out, data, n * sizeof(Window));
        *count = (int)n;
    }
    XFree(data);
    return out;
}

static Window read_active(void)
{
    Atom type;
    int fmt;
    unsigned long n, left;
    unsigned char *data = NULL;
    Window w = None;

    if (XGetWindowProperty(dpy, root, a_active, 0, 1, False, a_window,
                           &type, &fmt, &n, &left, &data) == Success &&
        data && n) {
        w = ((Window *)data)[0];
        XFree(data);
    }
    return w;
}

static char *window_title(Window w)
{
    Atom type;
    int fmt;
    unsigned long n, left;
    unsigned char *data = NULL;
    char *title = NULL;

    if (XGetWindowProperty(dpy, w, a_net_name, 0, 256, False, a_utf8,
                           &type, &fmt, &n, &left, &data) == Success && data) {
        title = strdup((char *)data);
        XFree(data);
    }
    if (!title &&
        XGetWindowProperty(dpy, w, a_wm_name, 0, 256, False, AnyPropertyType,
                           &type, &fmt, &n, &left, &data) == Success && data) {
        title = strdup((char *)data);
        XFree(data);
    }
    if (!title) title = strdup("Window");
    return title;
}

/* Read _NET_WM_ICON (width, height, then ARGB words) so every task button
 * shows the application's own icon rather than a name-based guess. */
static GdkPixbuf *window_icon(Window w)
{
    Atom type;
    int fmt;
    unsigned long n, left;
    unsigned char *data = NULL;
    GdkPixbuf *pix = NULL;

    if (XGetWindowProperty(dpy, w, a_net_icon, 0, 32 * 32 + 2, False,
                           XA_CARDINAL, &type, &fmt, &n, &left, &data)
            != Success || !data || n < 3) {
        if (data) XFree(data);
        return NULL;
    }

    unsigned long *words = (unsigned long *)data;
    int width = (int)words[0], height = (int)words[1];
    if (width > 0 && height > 0 && width <= 128 && height <= 128 &&
        n >= (unsigned long)(width * height + 2)) {
        pix = gdk_pixbuf_new(GDK_COLORSPACE_RGB, TRUE, 8, width, height);
        if (pix) {
            guchar *pixels = gdk_pixbuf_get_pixels(pix);
            int rowstride = gdk_pixbuf_get_rowstride(pix);
            for (int y = 0; y < height; y++) {
                for (int x = 0; x < width; x++) {
                    unsigned long argb = words[2 + y * width + x];
                    guchar *dst = pixels + y * rowstride + x * 4;
                    dst[0] = (argb >> 16) & 0xff;  /* R */
                    dst[1] = (argb >> 8) & 0xff;   /* G */
                    dst[2] = argb & 0xff;          /* B */
                    dst[3] = (argb >> 24) & 0xff;  /* A */
                }
            }
        }
    }
    XFree(data);
    return pix;
}

/* Ask the WM to do something. The WM grabs SubstructureRedirect on the root,
 * so a ClientMessage sent there is delivered to it. EWMH names the window the
 * message is about in `window` and puts the request details in data.l. */
static void send_root_message(Atom type, Window target, long data0)
{
    XEvent ev;
    memset(&ev, 0, sizeof(ev));
    ev.type = ClientMessage;
    ev.xclient.window = target;
    ev.xclient.message_type = type;
    ev.xclient.format = 32;
    ev.xclient.data.l[0] = data0;
    ev.xclient.data.l[1] = CurrentTime;
    XSendEvent(dpy, root, False,
               SubstructureRedirectMask | SubstructureNotifyMask, &ev);
    XFlush(dpy);
}

/* ------------------------------------------------------------------ */
/* wallpaper manager                                                   */
/* ------------------------------------------------------------------ */

static void draw_default(cairo_t *cr, int w, int h)
{
    /* Drawn at runtime: the desktop always has a wallpaper even on a fresh
     * image with no image files installed. */
    cairo_pattern_t *g = cairo_pattern_create_linear(0, 0, w, h);
    cairo_pattern_add_color_stop_rgb(g, 0.0, 0.14, 0.14, 0.14);
    cairo_pattern_add_color_stop_rgb(g, 0.55, 0.10, 0.10, 0.10);
    cairo_pattern_add_color_stop_rgb(g, 1.0, 0.06, 0.06, 0.06);
    cairo_set_source(cr, g);
    cairo_paint(cr);
    cairo_pattern_destroy(g);

    cairo_save(cr);
    cairo_translate(cr, w * 0.62, h * 0.42);
    cairo_rotate(cr, -0.5);
    int i;
    for (i = 0; i < 4; i++) {
        cairo_set_source_rgba(cr, 0.65, 0.65, 0.65, 0.03 + i * 0.01);
        cairo_new_path(cr);
        cairo_move_to(cr, -w, i * 70);
        cairo_line_to(cr, w, i * 70 + 40);
        cairo_line_to(cr, w, i * 70 + 110);
        cairo_line_to(cr, -w, i * 70 + 70);
        cairo_close_path(cr);
        cairo_fill(cr);
    }
    cairo_restore(cr);

    cairo_select_font_face(cr, "sans", CAIRO_FONT_SLANT_NORMAL,
                           CAIRO_FONT_WEIGHT_BOLD);
    cairo_set_font_size(cr, 72);
    cairo_set_source_rgba(cr, 0.75, 0.75, 0.75, 0.10);
    cairo_move_to(cr, w * 0.08, h * 0.52);
    cairo_show_text(cr, "BLAZE");
    cairo_set_font_size(cr, 20);
    cairo_set_source_rgba(cr, 0.7, 0.7, 0.7, 0.18);
    cairo_move_to(cr, w * 0.08 + 4, h * 0.52 + 30);
    cairo_show_text(cr, "Samsara desktop");
}

static char *pref_path(void)
{
    const char *home = g_get_home_dir();
    if (!home || !*home) home = "/root";
    return g_build_filename(home, PREF_REL, NULL);
}

static char *load_pref(void)
{
    char *path = pref_path();
    gchar *text = NULL;
    char *result = NULL;

    if (g_file_get_contents(path, &text, NULL, NULL) && text) {
        gchar *end = strpbrk(text, "\r\n");
        if (end) *end = 0;
        if (*text && g_file_test(text, G_FILE_TEST_IS_REGULAR))
            result = strdup(text);
    }
    if (text) g_free(text);
    g_free(path);
    return result;
}

static void save_pref(const char *path)
{
    char *full = pref_path();
    char *slash = strrchr(full, '/');
    if (slash) {
        *slash = 0;
        g_mkdir_with_parents(full, 0700);
    }
    g_free(full);
    if (path) {
        gchar *text = g_strdup_printf("%s\n", path);
        g_file_set_contents(pref_path(), text, -1, NULL);
        g_free(text);
    } else {
        unlink(pref_path());
    }
}

static void set_wallpaper(const char *path)
{
    int w = DisplayWidth(dpy, screen_num);
    int h = DisplayHeight(dpy, screen_num);
    int depth = DefaultDepth(dpy, screen_num);
    Pixmap pm = XCreatePixmap(dpy, root, (unsigned int)w, (unsigned int)h,
                              (unsigned int)depth);
    if (!pm) return;

    cairo_surface_t *surf = cairo_xlib_surface_create(dpy, pm,
        DefaultVisual(dpy, screen_num), w, h);
    cairo_t *cr = surf ? cairo_create(surf) : NULL;
    gboolean drawn = FALSE;

    if (cr && path && *path) {
        GError *err = NULL;
        GdkPixbuf *pix = gdk_pixbuf_new_from_file_at_scale(path, w, h, FALSE, &err);
        if (pix) {
            gdk_cairo_set_source_pixbuf(cr, pix, 0, 0);
            cairo_paint(cr);
            g_object_unref(pix);
            drawn = TRUE;
        }
        if (err) g_error_free(err);
    }
    if (cr && !drawn) draw_default(cr, w, h);
    if (cr) cairo_destroy(cr);
    if (surf) cairo_surface_destroy(surf);

    XChangeProperty(dpy, root, a_root_pmap, XA_PIXMAP, 32, PropModeReplace,
                    (unsigned char *)&pm, 1);
    XChangeProperty(dpy, root, a_eset_pmap, XA_PIXMAP, 32, PropModeReplace,
                    (unsigned char *)&pm, 1);
    XSetWindowBackgroundPixmap(dpy, root, pm);
    XClearWindow(dpy, root);
    XFlush(dpy);

    if (wall_pixmap && wall_pixmap != pm) XFreePixmap(dpy, wall_pixmap);
    wall_pixmap = pm;
    g_free(wallpaper_path);
    wallpaper_path = path ? strdup(path) : NULL;
}

static void on_wallpaper_chosen(GtkWidget *item, gpointer data)
{
    const char *path = (const char *)data;
    set_wallpaper(path);            /* NULL restores the drawn default */
    save_pref(path);
    (void)item;
}

static void build_wallpaper_menu(void)
{
    wall_default_item = menu_item("Default (Blaze gradient)", "image-x-generic");
    g_signal_connect(wall_default_item, "activate",
                     G_CALLBACK(on_wallpaper_chosen), NULL);
    gtk_menu_shell_append(GTK_MENU_SHELL(wall_menu), wall_default_item);

    DIR *dir = opendir(WALL_DIR);
    if (dir) {
        struct dirent *ent;
        char *names[64];
        int n = 0;
        while ((ent = readdir(dir)) && n < 64) {
            const char *name = ent->d_name;
            size_t len = strlen(name);
            if (len < 5 || strcmp(name + len - 4, ".png") != 0) continue;
            names[n++] = strdup(name);
        }
        closedir(dir);
        /* readdir order is filesystem order; a menu is easier to use sorted. */
        for (int i = 0; i < n; i++) {
            for (int j = i + 1; j < n; j++) {
                if (strcmp(names[i], names[j]) > 0) {
                    char *tmp = names[i]; names[i] = names[j]; names[j] = tmp;
                }
            }
        }
        for (int i = 0; i < n; i++) {
            char full[512];
            snprintf(full, sizeof(full), "%s/%s", WALL_DIR, names[i]);
            GtkWidget *item = menu_item(full, "image-x-generic");
            /* The callback data must outlive this function: GTK holds the
             * pointer until activation, so duplicate it and free on destroy. */
            char *stored = g_strdup(full);
            g_signal_connect(item, "activate",
                             G_CALLBACK(on_wallpaper_chosen), stored);
            g_signal_connect(item, "destroy", G_CALLBACK(g_free), stored);
            gtk_menu_shell_append(GTK_MENU_SHELL(wall_menu), item);
        }
    }
    gtk_widget_show_all(GTK_WIDGET(wall_menu));
}

/* ------------------------------------------------------------------ */
/* applications menu                                                   */
/* ------------------------------------------------------------------ */

static char *strip_field_codes(const char *exec)
{
    char *out = malloc(strlen(exec) + 1);
    int i = 0, j = 0;
    while (exec[i]) {
        if (exec[i] == '%' && exec[i + 1] &&
            strchr("fFuUick", exec[i + 1])) {
            i += 2;
            while (exec[i] == ' ') i++;
            continue;
        }
        out[j++] = exec[i++];
    }
    out[j] = 0;
    return out;
}

/* Launch through fork/execvp rather than g_spawn_command_line_async. On this
 * kernel a child forked from a process that has already initialised GObject
 * inherited that state into the new image and GLib aborted while trying to
 * register the fundamental types a second time. A plain exec leaves the
 * child's C library state entirely fresh. */
static void launch_command(GtkWidget *item, gpointer data)
{
    const char *exec = (const char *)data;
    char *cmd = strip_field_codes(exec);
    char *argv[17];
    int argc = 0;
    char *p = cmd;

    while (*p && argc < 16) {
        while (*p == ' ' || *p == '\t') p++;
        if (!*p) break;
        argv[argc++] = p;
        while (*p && *p != ' ' && *p != '\t') p++;
        if (*p) *p++ = 0;
    }
    argv[argc] = NULL;

    if (argc == 0) {
        free(cmd);
        return;
    }
    pid_t pid = fork();
    if (pid == 0) {
        execvp(argv[0], argv);
        _exit(127);
    }
    if (pid < 0)
        g_printerr("blaze-desktop: cannot launch %s\n", cmd);
    free(cmd);
    (void)item;
}

static void add_app_entries(void)
{
    const char *dirs[] = { "/usr/share/applications", NULL };
    for (int d = 0; dirs[d]; d++) {
        DIR *dir = opendir(dirs[d]);
        if (!dir) continue;
        struct dirent *ent;
        while ((ent = readdir(dir))) {
            const char *name = ent->d_name;
            size_t len = strlen(name);
            if (len < 9 || strcmp(name + len - 8, ".desktop")) continue;
            char full[512];
            snprintf(full, sizeof(full), "%s/%s", dirs[d], name);
            GKeyFile *kf = g_key_file_new();
            if (!g_key_file_load_from_file(kf, full, G_KEY_FILE_NONE, NULL)) {
                g_key_file_free(kf);
                continue;
            }
            if (g_key_file_get_boolean(kf, G_KEY_FILE_DESKTOP_GROUP,
                                       "NoDisplay", NULL) ||
                g_key_file_get_boolean(kf, G_KEY_FILE_DESKTOP_GROUP,
                                       "Hidden", NULL)) {
                g_key_file_free(kf);
                continue;
            }
            char *label = g_key_file_get_string(kf, G_KEY_FILE_DESKTOP_GROUP,
                                                "Name", NULL);
            char *exec = g_key_file_get_string(kf, G_KEY_FILE_DESKTOP_GROUP,
                                               "Exec", NULL);
            if (label && exec && *exec) {
                char *icon = g_key_file_get_string(kf, G_KEY_FILE_DESKTOP_GROUP,
                                                   "Icon", NULL);
                GtkWidget *item = menu_item(label, icon ? icon : "applications-system");
                if (icon) g_free(icon);
                g_signal_connect(item, "activate", G_CALLBACK(launch_command),
                                 g_strdup(exec));
                g_signal_connect(item, "destroy", G_CALLBACK(g_free),
                                 g_strdup(exec));
                gtk_menu_shell_append(GTK_MENU_SHELL(app_menu), item);
            } else {
                if (label) g_free(label);
                if (exec) g_free(exec);
            }
            g_key_file_free(kf);
        }
        closedir(dir);
    }
    GList *items = gtk_container_get_children(GTK_CONTAINER(app_menu));
    int have_items = items != NULL;
    g_list_free(items);
    if (!have_items) {
        GtkWidget *item = gtk_menu_item_new_with_label("No applications installed");
        gtk_widget_set_sensitive(item, FALSE);
        gtk_menu_shell_append(GTK_MENU_SHELL(app_menu), item);
    }
}

static void build_app_menu(void)
{
    app_menu = GTK_MENU(gtk_menu_new());

    GtkWidget *head = menu_item("Applications", "start-here");
    gtk_widget_set_sensitive(head, FALSE);
    gtk_menu_shell_append(GTK_MENU_SHELL(app_menu), head);
    gtk_menu_shell_append(GTK_MENU_SHELL(app_menu),
                          gtk_separator_menu_item_new());
    add_app_entries();

    gtk_menu_shell_append(GTK_MENU_SHELL(app_menu),
                          gtk_separator_menu_item_new());
    GtkWidget *wall_head = menu_item("Wallpaper", "preferences-system");
    gtk_widget_set_sensitive(wall_head, FALSE);
    gtk_menu_shell_append(GTK_MENU_SHELL(app_menu), wall_head);
    wall_menu = GTK_MENU(gtk_menu_new());
    gtk_menu_item_set_submenu(GTK_MENU_ITEM(wall_head), GTK_WIDGET(wall_menu));
    build_wallpaper_menu();

    gtk_menu_shell_append(GTK_MENU_SHELL(app_menu),
                          gtk_separator_menu_item_new());
    GtkWidget *logout = menu_item("Log out", "system-log-out");
    g_signal_connect(logout, "activate", G_CALLBACK(gtk_main_quit), NULL);
    gtk_menu_shell_append(GTK_MENU_SHELL(app_menu), logout);
    gtk_widget_show_all(GTK_WIDGET(app_menu));
}

/* ------------------------------------------------------------------ */
/* panel                                                               */
/* ------------------------------------------------------------------ */

static void on_task_clicked(GtkWidget *button, gpointer data)
{
    /* 1 = request from an ordinary application (as opposed to 2, from a
     * pager). The WM uses `window` to find which client to activate. */
    send_root_message(a_active_msg, (Window)(uintptr_t)data, 1);
    (void)button;
}

static void rebuild_tasklist(void)
{
    for (int i = 0; i < task_buttons_n; i++)
        gtk_container_remove(GTK_CONTAINER(task_box), task_buttons[i]);
    free(task_buttons);
    task_buttons = calloc(task_count ? task_count : 1, sizeof(GtkWidget *));
    task_buttons_n = 0;

    for (int i = 0; i < task_count; i++) {
        Window w = task_wins[i];
        char *title = window_title(w);
        char label[192];
        snprintf(label, sizeof(label), "%s", title);
        GdkPixbuf *pix = window_icon(w);
        const char *icon = "applications-system";
        if (!pix) {
            if (strstr(title, "st") || strstr(title, "bash")) icon = "utilities-terminal";
            else if (strstr(title, "about")) icon = "help-about";
        }
        GtkWidget *btn = icon_button(label, icon, title,
                                     G_CALLBACK(on_task_clicked),
                                     (gpointer)(uintptr_t)w);
        if (pix) {
            GtkWidget *img = gtk_image_new_from_pixbuf(pix);
            gtk_image_set_pixel_size(GTK_IMAGE(img), 16);
            gtk_button_set_image(GTK_BUTTON(btn), img);
            g_object_unref(pix);
        }
        if (w == active_win)
            gtk_style_context_add_class(gtk_widget_get_style_context(btn),
                                        "blaze-active-task");
        gtk_box_pack_start(GTK_BOX(task_box), btn, FALSE, FALSE, 2);
        gtk_widget_show(btn);
        task_buttons[task_buttons_n++] = btn;
        g_free(title);
    }
}

static void on_pager_clicked(GtkWidget *btn, gpointer data)
{
    send_root_message(a_current_msg, None, (long)(uintptr_t)data);
    (void)btn;
}

static void update_pager(void)
{
    GList *kids = gtk_container_get_children(GTK_CONTAINER(pager_box));
    int i = 0;
    for (GList *l = kids; l; l = l->next, i++) {
        GtkStyleContext *ctx = gtk_widget_get_style_context(GTK_WIDGET(l->data));
        if (i == current_desk)
            gtk_style_context_add_class(ctx, "blaze-active-desk");
        else
            gtk_style_context_remove_class(ctx, "blaze-active-desk");
    }
    g_list_free(kids);
}

static gboolean poll_windows(gpointer data)
{
    int n = 0, changed = 0;
    Window *list = read_client_list(&n);
    Window active = read_active();
    long desk = root_cardinal(a_current_desk, 0);

    /* Defensive: never offer the panel itself as a task, even if the WM
     * adopted it before its dock type was published. */
    if (panel_xid && list) {
        int k = 0;
        for (int i = 0; i < n; i++)
            if (list[i] != panel_xid) list[k++] = list[i];
        n = k;
    }

    if (n != task_count) {
        changed = 1;
    } else if (list && task_wins) {
        for (int i = 0; i < n; i++)
            if (list[i] != task_wins[i]) { changed = 1; break; }
    }
    if (changed || active != active_win) {
        free(task_wins);
        task_wins = list;
        task_count = n;
        active_win = active;
        rebuild_tasklist();
    } else {
        free(list);
    }
    if (desk != current_desk) {
        current_desk = (int)desk;
        update_pager();
    }
    (void)data;
    return TRUE;
}

static gboolean tick_clock(gpointer data)
{
    time_t t = time(NULL);
    struct tm tm;
    localtime_r(&t, &tm);
    char buf[64], tip[96];
    strftime(buf, sizeof(buf), "%a %d %b  %H:%M", &tm);
    strftime(tip, sizeof(tip), "%A, %d %B %Y", &tm);
    gtk_label_set_text(GTK_LABEL(clock_label), buf);
    gtk_widget_set_tooltip_text(clock_label, tip);
    (void)data;
    return TRUE;
}

static void show_app_menu(GtkWidget *button, gpointer data)
{
    if (!menu_attached) {
        gtk_menu_attach_to_widget(app_menu, button, NULL);
        menu_attached = 1;
    }
    gtk_menu_popup_at_widget(app_menu, button,
                             GDK_GRAVITY_SOUTH_WEST, GDK_GRAVITY_NORTH_WEST,
                             NULL);
    (void)data;
}

static GtkWidget *make_button(const char *label, const char *tip,
                              GCallback cb, gpointer data)
{
    GtkWidget *b = gtk_button_new_with_label(label);
    gtk_widget_set_can_focus(b, FALSE);
    if (tip) gtk_widget_set_tooltip_text(b, tip);
    if (cb) g_signal_connect(b, "clicked", cb, data);
    return b;
}


/* Icons come from the installed Adwaita icon theme through GTK's own
 * lookup. The theme is forced explicitly in main(), because relying on the
 * settings file alone left the panel with no icons on this image. */
static GdkPixbuf *load_icon(const char *name, int size)
{
    if (!name || !*name) return NULL;

    if (strcmp(name, "samsara") == 0) {
        return gdk_pixbuf_new_from_file_at_size("/usr/share/about/samsara.png",
                                                size, size, NULL);
    }

    if (icon_theme) {
        GdkPixbuf *pix = gtk_icon_theme_load_icon(
            icon_theme, name, size,
            GTK_ICON_LOOKUP_FORCE_SIZE | GTK_ICON_LOOKUP_USE_BUILTIN, NULL);
        if (pix) return pix;
    }

    /* Last resort: read the real theme's PNG directly, still no generated
     * artwork involved. */
    static const int sizes[] = {16, 22, 24, 32, 48};
    static const char *contexts[] = {
        "apps", "legacy", "actions", "places", "status", "devices",
        "mimetypes", "categories", NULL
    };
    for (unsigned i = 0; i < sizeof(sizes) / sizeof(sizes[0]); i++) {
        for (int c = 0; contexts[c]; c++) {
            char path[256];
            snprintf(path, sizeof(path),
                     "/usr/share/icons/Adwaita/%dx%d/%s/%s.png",
                     sizes[i], sizes[i], contexts[c], name);
            if (g_file_test(path, G_FILE_TEST_IS_REGULAR)) {
                GdkPixbuf *pix = gdk_pixbuf_new_from_file_at_size(path, size, size, NULL);
                if (pix) return pix;
            }
        }
    }
    return NULL;
}

static GtkWidget *icon_image(const char *name, int size)
{
    GdkPixbuf *pix = load_icon(name, size);
    if (pix) {
        GtkWidget *img = gtk_image_new_from_pixbuf(pix);
        g_object_unref(pix);
        return img;
    }
    GtkWidget *img = gtk_image_new_from_icon_name(name ? name : "image-missing",
                                                  GTK_ICON_SIZE_MENU);
    gtk_image_set_pixel_size(GTK_IMAGE(img), size);
    return img;
}

/* XFCE-style panel button: a real icon from the installed icon theme next
 * to a short label, never a glyph standing in for one. */
static GtkWidget *icon_button(const char *label, const char *icon,
                              const char *tip, GCallback cb, gpointer data)
{
    GtkWidget *b = gtk_button_new_with_label(label ? label : "");
    gtk_widget_set_can_focus(b, FALSE);
    if (icon && *icon) {
        gtk_button_set_image(GTK_BUTTON(b), icon_image(icon, 16));
        gtk_button_set_image_position(GTK_BUTTON(b), GTK_POS_LEFT);
        gtk_button_set_always_show_image(GTK_BUTTON(b), TRUE);
    }
    if (tip) gtk_widget_set_tooltip_text(b, tip);
    if (cb) g_signal_connect(b, "clicked", cb, data);
    return b;
}

/* Menu items carry icons too, the way XFCE's applications menu does. */
static GtkWidget *menu_item(const char *label, const char *icon)
{
    GtkWidget *item = gtk_menu_item_new();
    GtkWidget *box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    if (icon && *icon)
        gtk_box_pack_start(GTK_BOX(box), icon_image(icon, 16), FALSE, FALSE, 0);
    GtkWidget *lbl = gtk_label_new(label);
    gtk_widget_set_halign(lbl, GTK_ALIGN_START);
    gtk_box_pack_start(GTK_BOX(box), lbl, TRUE, TRUE, 0);
    gtk_container_add(GTK_CONTAINER(item), box);
    return item;
}

static void set_panel_xprops(void)
{
    GdkWindow *gwin = gtk_widget_get_window(panel_window);
    if (!gwin) return;
    /* The panel is a permanent fixture, not a managed window. Making it
     * override-redirect means the WM never frames it, never offers a title
     * bar for it and cannot take it down with a normal window close. */
    gdk_window_set_override_redirect(gwin, TRUE);
    Window xw = gdk_x11_window_get_xid(gwin);

    XChangeProperty(dpy, xw, a_window_type, XA_ATOM, 32, PropModeReplace,
                    (unsigned char *)&a_dock_type, 1);

    /* bottom strut: left, right, top, bottom, then its start/end coordinates */
    long strut[12] = {0, 0, 0, PANEL_H, 0, 0, 0, 0, 0, 0, 0, 0};
    Atom partial = XInternAtom(dpy, "_NET_WM_STRUT_PARTIAL", False);
    XChangeProperty(dpy, xw, XInternAtom(dpy, "_NET_WM_STRUT", False),
                    a_cardinal, 32, PropModeReplace, (unsigned char *)strut, 4);
    XChangeProperty(dpy, xw, partial, a_cardinal, 32, PropModeReplace,
                    (unsigned char *)strut, 12);
    XFlush(dpy);
    panel_xid = xw;
}

static void build_panel(void)
{
    GdkDisplay *display = gdk_display_get_default();
    GdkMonitor *monitor = gdk_display_get_monitor(display, 0);
    GdkRectangle geometry;
    gdk_monitor_get_geometry(monitor, &geometry);
    int w = geometry.width;
    int h = geometry.height;

    panel_window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(panel_window), "Blaze Panel");
    gtk_window_set_decorated(GTK_WINDOW(panel_window), FALSE);
    gtk_window_set_resizable(GTK_WINDOW(panel_window), FALSE);
    gtk_window_set_type_hint(GTK_WINDOW(panel_window), GDK_WINDOW_TYPE_HINT_DOCK);
    gtk_window_set_skip_taskbar_hint(GTK_WINDOW(panel_window), TRUE);
    gtk_window_set_skip_pager_hint(GTK_WINDOW(panel_window), TRUE);
    gtk_window_set_default_size(GTK_WINDOW(panel_window), w, PANEL_H);
    gtk_window_move(GTK_WINDOW(panel_window), 0, h - PANEL_H);
    /* Greybird styles XFCE panels through this pair of style classes; using
     * them gives Blaze the real theme's panel chrome and button states. */
    gtk_style_context_add_class(gtk_widget_get_style_context(panel_window),
                                "xfce4-panel");
    gtk_style_context_add_class(gtk_widget_get_style_context(panel_window),
                                "background");
    g_signal_connect(panel_window, "realize", G_CALLBACK(set_panel_xprops), NULL);
    g_signal_connect(panel_window, "destroy", G_CALLBACK(gtk_main_quit), NULL);

    GtkWidget *bar = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 4);
    gtk_widget_set_name(bar, "blaze-panel");
    gtk_container_add(GTK_CONTAINER(panel_window), bar);

    build_app_menu();
    menu_button = icon_button("Applications", "samsara",
                              "Applications and wallpaper",
                              G_CALLBACK(show_app_menu), NULL);
    gtk_button_set_image(GTK_BUTTON(menu_button), icon_image("samsara", 22));
    gtk_widget_set_name(menu_button, "blaze-menu-button");
    gtk_box_pack_start(GTK_BOX(bar), menu_button, FALSE, FALSE, 2);

    GtkWidget *term = icon_button("Terminal", "utilities-terminal",
                                  "Open a terminal",
                                  G_CALLBACK(launch_command), (gpointer)"st");
    gtk_box_pack_start(GTK_BOX(bar), term, FALSE, FALSE, 2);
    GtkWidget *about = icon_button("About", "help-about",
                                   "About this system",
                                   G_CALLBACK(launch_command), (gpointer)"about");
    gtk_box_pack_start(GTK_BOX(bar), about, FALSE, FALSE, 2);

    gtk_box_pack_start(GTK_BOX(bar),
                       gtk_separator_new(GTK_ORIENTATION_VERTICAL),
                       FALSE, FALSE, 3);

    task_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 2);
    gtk_box_pack_start(GTK_BOX(bar), task_box, TRUE, TRUE, 2);

    gtk_box_pack_end(GTK_BOX(bar),
                     gtk_separator_new(GTK_ORIENTATION_VERTICAL),
                     FALSE, FALSE, 3);

    /* Indicator area, like XFCE's panel plugins. */
    for (const char *const *icon = (const char *const[]){
             "audio-volume-high", "network-workgroup", NULL }; *icon; icon++) {
        GtkWidget *img = icon_image(*icon, 16);
        gtk_widget_set_tooltip_text(img, "Status");
        gtk_box_pack_end(GTK_BOX(bar), img, FALSE, FALSE, 3);
    }
    gtk_box_pack_end(GTK_BOX(bar),
                     gtk_separator_new(GTK_ORIENTATION_VERTICAL),
                     FALSE, FALSE, 3);

    pager_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 1);
    for (int i = 0; i < DESKTOPS; i++) {
        char lbl[8];
        snprintf(lbl, sizeof(lbl), "%d", i + 1);
        GtkWidget *b = make_button(lbl, "Switch workspace",
                                   G_CALLBACK(on_pager_clicked),
                                   (gpointer)(uintptr_t)i);
        gtk_style_context_add_class(gtk_widget_get_style_context(b),
                                    "blaze-desk");
        gtk_widget_set_size_request(b, 26, 24);
        gtk_box_pack_start(GTK_BOX(pager_box), b, FALSE, FALSE, 1);
    }
    gtk_box_pack_end(GTK_BOX(bar), pager_box, FALSE, FALSE, 2);

    clock_label = gtk_label_new("");
    gtk_widget_set_name(clock_label, "blaze-clock");
    gtk_box_pack_end(GTK_BOX(bar), clock_label, FALSE, FALSE, 8);

    GtkWidget *out = icon_button(NULL, "system-log-out", "Log out",
                                 G_CALLBACK(gtk_main_quit), NULL);
    gtk_box_pack_end(GTK_BOX(bar), out, FALSE, FALSE, 2);

    gtk_widget_show_all(panel_window);
    set_panel_xprops();
    poll_windows(NULL);
    tick_clock(NULL);
    g_timeout_add(350, poll_windows, NULL);
    g_timeout_add(1000, tick_clock, NULL);
}

/* ------------------------------------------------------------------ */
/* main                                                                */
/* ------------------------------------------------------------------ */

static void load_css(void)
{
    GtkCssProvider *provider = gtk_css_provider_new();
    const char *path = "/usr/share/blaze/blaze.css";
    if (access(path, R_OK) == 0) {
        GError *err = NULL;
        gtk_css_provider_load_from_path(provider, path, &err);
        if (err) {
            g_printerr("blaze-desktop: CSS: %s\n", err->message);
            g_error_free(err);
        }
    }
    gtk_style_context_add_provider_for_screen(
        gdk_screen_get_default(), GTK_STYLE_PROVIDER(provider),
        GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);
    g_object_unref(provider);
}

int main(int argc, char **argv)
{
    /* Launched children are not waited for; the kernel reaps them when the
     * session ends, and ignoring SIGCHLD avoids a pile of zombies. */
    signal(SIGCHLD, SIG_IGN);
    gtk_init(&argc, &argv);

    icon_theme = gtk_icon_theme_get_default();
    gtk_icon_theme_append_search_path(icon_theme, "/usr/share/icons");
    gtk_icon_theme_set_custom_theme(icon_theme, "Adwaita");

    dpy = gdk_x11_display_get_xdisplay(gdk_display_get_default());
    XSetErrorHandler(blaze_x_error);
    screen_num = DefaultScreen(dpy);
    root = RootWindow(dpy, screen_num);
    init_atoms();
    load_css();

    /* BLAZE_WALLPAPER wins over the saved preference, which wins over the
     * drawn default. The setting is a file so it survives a logout. */
    const char *env_path = g_getenv("BLAZE_WALLPAPER");
    wallpaper_path = load_pref();
    if (!wallpaper_path) wallpaper_path = g_strdup(env_path ? env_path : NULL);
    set_wallpaper(wallpaper_path);
    save_pref(wallpaper_path);

    build_panel();
    fprintf(stderr, "blaze-desktop: panel up, wallpaper set\n");
    gtk_main();
    return 0;
}
