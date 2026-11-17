// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// The Samsara TUI installer.
//
// A bsddialog front end for the system's configuration: the login account
// (name and password), the keyboard layout, the message of the day. It writes
// /etc, and since the machine now boots with `root=ext2` -- the first ext2-
// bearing block device mounted over / -- every one of those writes lands on
// the disk. That is the install: run this on a freshly provisioned disk image
// and the machine is set up. It runs before the first login prompt, and again
// on every boot until it has applied an account and left /etc/setup-done.
//
// The dialogs are bsddialog (NBD/coresoftware/bsddialog) over netbsd-curses
// (NBD/coresoftware/netbsd-curses), which is the whole point: this program is
// the first consumer of the TUI stack the ports build.

#include <crypt.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/random.h>
#include <unistd.h>

#include <bsddialog.h>
#include <bsddialog_theme.h>

// The alphabet crypt(3)'s base64 encoding uses, and therefore the only
// characters a salt may contain. (The same table mkpasswd carries; the two
// programs hash the same field of the same file.)
static const char B64[] =
    "./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

// Longest password accepted. crypt(3) has no limit; this bounds the buffers,
// exactly as mkpasswd does.
#define MAX_PASSWORD 128
#define SALT_LEN 16

static struct bsddialog_conf conf;

// A login name: non-empty, at most 31 characters, and made of the characters
// getpwnam and the shell both survive -- a letter or underscore first, then
// letters, digits, underscores, hyphens. This is not a law of the passwd
// format; it is the intersection of what every consumer of the name assumes.
static bool name_ok(const char *name)
{
	if (name[0] == '\0')
		return false;
	if (!((name[0] >= 'a' && name[0] <= 'z') ||
	      (name[0] >= 'A' && name[0] <= 'Z') || name[0] == '_'))
		return false;
	for (const char *p = name; *p != '\0'; p++) {
		if (!(( *p >= 'a' && *p <= 'z') || (*p >= 'A' && *p <= 'Z') ||
		      (*p >= '0' && *p <= '9') || *p == '_' || *p == '-'))
			return false;
	}
	return true;
}

// One menu row: a name, a description, and where the cursor lands.
static bool main_menu(int *choice)
{
	struct bsddialog_menuitem items[] = {
		{ .prefix = "", .on = false, .depth = 0,
		  .name = "account", .desc = "Set the username and password",
		  .bottomdesc = "The account is named here and its password is "
		      "hashed (SHA-512-crypt) into /etc/passwd." },
		{ .prefix = "", .on = false, .depth = 0,
		  .name = "keymap", .desc = "Set the keyboard layout",
		  .bottomdesc = "Written to /etc/keymap.conf; inputd reads it at startup." },
		{ .prefix = "", .on = false, .depth = 0,
		  .name = "motd", .desc = "Edit the message of the day",
		  .bottomdesc = "Written to /etc/motd, printed before the login prompt." },
		{ .prefix = "", .on = false, .depth = 0,
		  .name = "apply", .desc = "Apply and write the configuration",
		  .bottomdesc = "Writes /etc. With the disk mounted over / this is the install." },
		{ .prefix = "", .on = false, .depth = 0,
		  .name = "quit", .desc = "Leave the installer",
		  .bottomdesc = "Nothing is written until you choose Apply." },
	};
	int focus = 0;

	int ret = bsddialog_menu(&conf, "What do you want to configure?",
	    16, 60, 5, 5, items, &focus);
	if (ret == BSDDIALOG_ERROR)
		fprintf(stderr, "installer: menu: %s\n", bsddialog_geterror());
	if (ret != BSDDIALOG_OK)
		return false;
	*choice = focus;
	return true;
}

// The account: a name, a password asked twice, hashed here. Returns the hash
// in a static buffer and the name in `user_out`, or NULL when the user backed
// out or the form did not validate. The account keeps uid 0 and the home
// /root -- it is the machine's administrator account, merely named; the home
// directory story is one less thing a first boot can get wrong.
static const char *ask_account(char *user_out, size_t user_len)
{
	static char hash_out[256];
	static char user[32];
	static char first[MAX_PASSWORD];
	static char second[MAX_PASSWORD];
	struct bsddialog_formitem fields[3];
	int focus = 0;

	memset(fields, 0, sizeof(fields));
	memset(user, 0, sizeof(user));
	memset(first, 0, sizeof(first));
	memset(second, 0, sizeof(second));

	// The label and field rows follow the bsddialog form example: one row
	// per item, the form as tall as the items.
	fields[0].label = "Username:";
	fields[0].ylabel = 0;
	fields[0].xlabel = 1;
	fields[0].yfield = 0;
	fields[0].xfield = 12;
	fields[0].fieldlen = 24;
	fields[0].maxvaluelen = sizeof(user) - 1;
	fields[0].value = user;

	fields[1].label = "Password:";
	fields[1].ylabel = 1;
	fields[1].xlabel = 1;
	fields[1].yfield = 1;
	fields[1].xfield = 12;
	fields[1].fieldlen = 24;
	fields[1].maxvaluelen = MAX_PASSWORD - 1;
	fields[1].value = first;
	fields[1].flags = BSDDIALOG_FIELDHIDDEN;

	fields[2].label = "Confirm:";
	fields[2].ylabel = 2;
	fields[2].xlabel = 1;
	fields[2].yfield = 2;
	fields[2].xfield = 12;
	fields[2].fieldlen = 24;
	fields[2].maxvaluelen = MAX_PASSWORD - 1;
	fields[2].value = second;
	fields[2].flags = BSDDIALOG_FIELDHIDDEN;

	int ret = bsddialog_form(&conf, "New account", 11, 50, 3, 3,
	    fields, &focus);
	// The form's answers are not the buffers pointed at by fields[].value:
	// on OK bsddialog replaces each .value with its own allocated string
	// (see bsddialog(3): the caller frees it). Copy the answers into this
	// function's buffers and release bsddialog's before anything potentially reads them.
	if (ret == BSDDIALOG_OK) {
		snprintf(user, sizeof(user), "%s",
		    fields[0].value ? fields[0].value : "");
		snprintf(first, sizeof(first), "%s",
		    fields[1].value ? fields[1].value : "");
		snprintf(second, sizeof(second), "%s",
		    fields[2].value ? fields[2].value : "");
		free(fields[0].value);
		free(fields[1].value);
		free(fields[2].value);
	}
	// TEMP-DEBUG: which validation branch runs after the form. Direct to
	// the console: if even this does not show, the write path itself is
	// the suspect.
	{ char dbg[160]; int dn = snprintf(dbg, sizeof(dbg),
	    "\ninstaller: dbg form ret=%d user=[%s] first0=%d match=%d\n", ret,
	    user, (int)first[0], strcmp(first, second));
	  int cfd = open("/dev/console", O_WRONLY);
	  if (cfd >= 0) { ssize_t ig = write(cfd, dbg, (size_t)dn); (void)ig; close(cfd); } }
	if (ret != BSDDIALOG_OK)
		return NULL;

	if (!name_ok(user)) {
		{ int cfd = open("/dev/console", O_WRONLY); if (cfd >= 0) {
		    ssize_t ig = write(cfd, "\ninstaller: dbg branch name_ok failed\n", 38);
		    (void)ig; close(cfd); } }
		bsddialog_msgbox(&conf,
		    "The username is empty or has a character that is not\n"
		    "a letter, digit, underscore, or hyphen -- nothing changed.",
		    7, 54);
		return NULL;
	}
	if (first[0] == '\0') {
		bsddialog_msgbox(&conf, "The password is empty -- nothing changed.",
		    5, 45);
		return NULL;
	}
	if (strcmp(first, second) != 0) {
		bsddialog_msgbox(&conf, "The two passwords do not match -- nothing changed.",
		    5, 50);
		return NULL;
	}

	// The salt, from the kernel's entropy pool, rejection-sampled into the
	// base64 alphabet so every character is uniform.
	unsigned char rnd[SALT_LEN];
	char salt[SALT_LEN + 1];
	if (getrandom(rnd, sizeof(rnd), 0) != (ssize_t)sizeof(rnd)) {
		bsddialog_msgbox(&conf, "No entropy for a salt -- nothing changed.",
		    5, 48);
		return NULL;
	}
	for (size_t i = 0; i < SALT_LEN; i++)
		salt[i] = B64[rnd[i] & 0x3f];
	salt[SALT_LEN] = '\0';

	char setting[32];
	strcpy(setting, "$6$");
	strcat(setting, salt);

	char *hash = crypt(first, setting);
	if (!hash || hash[0] != '$') {
		bsddialog_msgbox(&conf, "crypt(3) refused the setting -- nothing changed.",
		    5, 52);
		return NULL;
	}
	snprintf(hash_out, sizeof(hash_out), "%s", hash);
	snprintf(user_out, user_len, "%s", user);

	// The answers are not going anywhere from here, but the buffers they
	// sat in leave memory cleaner without them. explicit_bzero(3) is not
	// in mlibc, so the clearing is done the way it would be implemented:
	// through a volatile pointer the compiler may not optimize away.
	volatile unsigned char *clear = (volatile unsigned char *)user;
	for (size_t i = 0; i < sizeof(user); i++)
		clear[i] = 0;
	clear = (volatile unsigned char *)first;
	for (size_t i = 0; i < sizeof(first); i++)
		clear[i] = 0;
	clear = (volatile unsigned char *)second;
	for (size_t i = 0; i < sizeof(second); i++)
		clear[i] = 0;
	return hash_out;
}

// The keyboard layout: a radiolist over the layouts inputd's keymaps cover.
// Returns the chosen layout name, or NULL on Cancel.
static const char *ask_keymap(void)
{
	static const char *layouts[] = { "us", "de", "fr", "es", "uk" };
	struct bsddialog_menuitem items[5];
	memset(items, 0, sizeof(items));
	for (size_t i = 0; i < 5; i++) {
		items[i].prefix = "";
		items[i].on = (strcmp(layouts[i], "us") == 0);
		items[i].depth = 0;
		items[i].name = (char *)layouts[i];
		items[i].desc = (char *)layouts[i];
		items[i].bottomdesc = "";
	}
	int focus = 0;

	int ret = bsddialog_radiolist(&conf, "Keyboard layout", 13, 40, 5, 5,
	    items, &focus);
	if (ret != BSDDIALOG_OK)
		return NULL;
	return layouts[focus];
}

// The message of the day: one line, stored with the trailing newline. Returns
// NULL on Cancel or when nothing was typed.
static const char *ask_motd(void)
{
	static char text[256];
	struct bsddialog_formitem field;
	int focus = 0;

	memset(&field, 0, sizeof(field));
	memset(text, 0, sizeof(text));
	field.label = "MOTD:";
	field.ylabel = 1;
	field.xlabel = 1;
	field.yfield = 1;
	field.xfield = 8;
	field.fieldlen = 30;
	field.maxvaluelen = sizeof(text) - 2;
	field.value = text;

	int ret = bsddialog_form(&conf, "Message of the day", 7, 50, 1, 1,
	    &field, &focus);
	// Same contract as ask_account: on OK the field's .value is bsddialog's
	// own allocated string, not this function's buffer.
	if (ret == BSDDIALOG_OK) {
		snprintf(text, sizeof(text), "%s",
		    field.value ? field.value : "");
		free(field.value);
	}
	if (ret != BSDDIALOG_OK || text[0] == '\0')
		return NULL;
	text[sizeof(text) - 2] = '\0';
	strcat(text, "\n");
	return text;
}

// A `mkdir -p`-less write: one file, whole contents, loud on failure. The
// installer reports and carries on -- one file that could not be written is
// not a reason the rest must not be.
static void write_file(const char *path, const char *data)
{
	FILE *f = fopen(path, "w");
	if (!f) {
		fprintf(stderr, "installer: %s: %s\n", path, strerror(errno));
		return;
	}
	size_t len = strlen(data);
	if (len && fwrite(data, 1, len, f) != len)
		fprintf(stderr, "installer: %s: %s\n", path, strerror(errno));
	if (fclose(f) != 0)
		fprintf(stderr, "installer: %s: %s\n", path, strerror(errno));
}

int main(void)
{
	// The console the getty hands over does not always carry a TERM, and
	// curses will not paint a box without one. xterm's description covers
	// the ANSI basics every terminal here speaks.
	const char *term = getenv("TERM");
	if (!term || !*term)
		setenv("TERM", "xterm", 1);

	if (bsddialog_init() != BSDDIALOG_OK) {
		fprintf(stderr, "installer: bsddialog: %s\n", bsddialog_geterror());
		return 1;
	}
	bsddialog_initconf(&conf);
	conf.title = "Samsara Installer";
	// Dashed borders drawn with plain "|", "-", "+" characters, the way
	// the classic installers drew their boxes. bsddialog's default is
	// line-drawing characters through curses' ACS, which depends on the
	// terminal font carrying the box-drawing block; ASCII is honest ink
	// on every terminal this system talks to.
	conf.ascii_lines = true;
	// Repaint the dialog's area with the screen colour when it closes,
	// so consecutive dialogs do not leave each other behind.
	conf.clear = true;

	// The auto-detected theme is not trustworthy on a terminal whose
	// colour support curses may or may not report, and its failure mode
	// is a button drawn black on black. Set the colours the same way the
	// classic installers had them: blue screen, silver dialog, buttons
	// as <Ok> with the shortcut letter in red.
	struct bsddialog_theme t;
	bsddialog_get_theme(&t);
	t.screen.color = bsddialog_color(BSDDIALOG_CYAN, BSDDIALOG_BLUE, 0);
	t.dialog.color = bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.dialog.titlecolor =
	    bsddialog_color(BSDDIALOG_BLUE, BSDDIALOG_WHITE, BSDDIALOG_BOLD);
	t.dialog.lineraisecolor =
	    bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.dialog.linelowercolor =
	    bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.dialog.bottomtitlecolor =
	    bsddialog_color(BSDDIALOG_BLUE, BSDDIALOG_WHITE, BSDDIALOG_BOLD);
	t.dialog.arrowcolor = bsddialog_color(BSDDIALOG_BLUE, BSDDIALOG_WHITE, 0);
	t.menu.f_prefixcolor =
	    bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.menu.prefixcolor = bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.menu.f_selectorcolor =
	    bsddialog_color(BSDDIALOG_WHITE, BSDDIALOG_BLUE, 0);
	t.menu.selectorcolor = bsddialog_color(BSDDIALOG_WHITE, BSDDIALOG_BLUE, 0);
	t.menu.f_desccolor = bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.menu.desccolor = bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.menu.f_namecolor = bsddialog_color(BSDDIALOG_WHITE, BSDDIALOG_BLUE, 0);
	t.menu.namecolor = bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.menu.f_shortcutcolor =
	    bsddialog_color(BSDDIALOG_RED, BSDDIALOG_BLUE, 0);
	t.menu.shortcutcolor = bsddialog_color(BSDDIALOG_RED, BSDDIALOG_WHITE, 0);
	t.menu.bottomdesccolor =
	    bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.menu.sepnamecolor = bsddialog_color(BSDDIALOG_RED, BSDDIALOG_WHITE, 0);
	t.menu.sepdesccolor = bsddialog_color(BSDDIALOG_RED, BSDDIALOG_WHITE, 0);
	t.form.f_fieldcolor =
	    bsddialog_color(BSDDIALOG_WHITE, BSDDIALOG_BLUE, 0);
	t.form.fieldcolor =
	    bsddialog_color(BSDDIALOG_WHITE, BSDDIALOG_BLUE, BSDDIALOG_BOLD);
	t.form.readonlycolor = bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.form.bottomdesccolor =
	    bsddialog_color(BSDDIALOG_WHITE, BSDDIALOG_BLUE, 0);
	t.bar.f_color = bsddialog_color(BSDDIALOG_WHITE, BSDDIALOG_BLUE, 0);
	t.bar.color = bsddialog_color(BSDDIALOG_WHITE, BSDDIALOG_BLUE, 0);
	t.button.minmargin = 1;
	t.button.maxmargin = 2;
	t.button.leftdelim = '<';
	t.button.rightdelim = '>';
	t.button.f_delimcolor =
	    bsddialog_color(BSDDIALOG_WHITE, BSDDIALOG_BLUE, 0);
	t.button.delimcolor = bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.button.f_color = bsddialog_color(BSDDIALOG_WHITE, BSDDIALOG_BLUE, 0);
	t.button.color = bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	t.button.f_shortcutcolor =
	    bsddialog_color(BSDDIALOG_RED, BSDDIALOG_BLUE, BSDDIALOG_BOLD);
	t.button.shortcutcolor =
	    bsddialog_color(BSDDIALOG_RED, BSDDIALOG_WHITE, BSDDIALOG_BOLD);
	t.spinbox.f_color = bsddialog_color(BSDDIALOG_WHITE, BSDDIALOG_BLUE, 0);
	t.spinbox.color = bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	bsddialog_set_theme(&t);
	// The top bar: program name on row 0 and a dashed rule across the
	// screen, the banner the classic installers sat their dialogs under.
	// It is drawn once on the screen background and survives every
	// dialog that follows, none of which reach row 0.
	bsddialog_backtitle(&conf, "Samsara Installer");

	{
		char text[1024];
		snprintf(text, sizeof(text),
		    "Welcome to the Samsara installer.\n\n"
		    "This is a first boot on an unconfigured disk. Name the\n"
		    "account you will log in with, set its password, and set\n"
		    "the keyboard layout and message of the day. The machine\n"
		    "booted with the disk mounted over /, so applying writes\n"
		    "it to disk.\n\n"
		    "Nothing is written until you choose Apply.");
		int mret = bsddialog_msgbox(&conf, text, 15, 60);
		if (mret == BSDDIALOG_ERROR)
			fprintf(stderr, "installer: msgbox: %s\n",
			    bsddialog_geterror());
	}

	// What has been set since the last Apply, applied as one batch. The
	// account name starts at the machine's own: root, until it is named.
	const char *hash = NULL;
	char username[32] = "root";
	const char *keymap = NULL;
	const char *motd = NULL;

	for (;;) {
		int choice = -1;
		if (!main_menu(&choice))
			break;  // Esc / Cancel quits the installer.

		if (choice == 0) {
			hash = ask_account(username, sizeof(username));
		} else if (choice == 1) {
			keymap = ask_keymap();
		} else if (choice == 2) {
			motd = ask_motd();
		} else if (choice == 3) {
			// Apply: what was actually set decides what is written.
			if (!hash && !keymap && !motd) {
				bsddialog_msgbox(&conf,
				    "Nothing to apply. nothing has been set.",
				    5, 46);
				continue;
			}

			char summary[512];
			snprintf(summary, sizeof(summary),
			    "Write the configuration to /etc?\n\n"
			    "  account: %s\n"
			    "  password: %s\n"
			    "  keyboard layout: %s\n"
			    "  message of the day: %s\n",
			    username,
			    hash ? "set" : "(unchanged)",
			    keymap ? keymap : "(unchanged)",
			    motd ? "set" : "(unchanged)");
			if (bsddialog_yesno(&conf, summary, 12, 50)
			    != BSDDIALOG_YES)
				continue;

			bsddialog_infobox(&conf, "Writing...", 4, 24);

			// The password line, in the format init writes and getty
			// reads: the named account with uid 0 and the home /root,
			// and the nobody account after it.
			if (hash) {
				char passwd[512];
				snprintf(passwd, sizeof(passwd),
				    "%s:%s:0:0:%s:/root:/bin/bash\n"
				    "nobody:x:65534:65534:nobody:/nonexistent:/bin/false\n",
				    username, hash, username);
				write_file("/etc/passwd", passwd);

				// The setup marker: init runs this installer again
				// at the next boot until the file is on the disk.
				write_file("/etc/setup-done", "applied\n");
			}
			if (keymap) {
				char line[32];
				snprintf(line, sizeof(line), "%s\n", keymap);
				write_file("/etc/keymap.conf", line);
			}
			if (motd)
				write_file("/etc/motd", motd);

			bsddialog_msgbox(&conf,
			    "Done. The configuration is on disk;\n"
			    "it is read at the next boot.",
			    6, 48);
		} else {
			break;  // quit
		}
	}

	bsddialog_end();
	return 0;
}
