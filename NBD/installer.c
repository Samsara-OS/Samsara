// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// The Samsara TUI installer.
//
// A bsddialog front end for the system's configuration: the root password,
// the keyboard layout, the message of the day. It writes /etc, and since the
// machine now boots with `root=ext2` -- the first ext2-bearing block device
// mounted over / -- every one of those writes lands on the disk. That is the
// install: run this on a freshly provisioned disk image and the machine is
// set up.
//
// The dialogs are bsddialog (NBD/coresoftware/bsddialog) over netbsd-curses
// (NBD/coresoftware/netbsd-curses), which is the whole point: this program is
// the first consumer of the TUI stack the ports build.

#include <crypt.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/random.h>
#include <unistd.h>

#include <bsddialog.h>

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

// One menu row: a name, a description, and where the cursor lands.
static bool main_menu(int *choice)
{
	struct bsddialog_menuitem items[] = {
		{ .prefix = "", .on = false, .depth = 0,
		  .name = "password", .desc = "Set the root password",
		  .bottomdesc = "Hashed with SHA-512-crypt and written to /etc/passwd." },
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
	if (ret != BSDDIALOG_OK)
		return false;
	*choice = focus;
	return true;
}

// The root password: asked twice, hidden, hashed here. Returns the hash in a
// static buffer, or NULL when the user backed out or the two did not match.
static const char *ask_password(void)
{
	static char hash_out[256];
	static char first[MAX_PASSWORD];
	static char second[MAX_PASSWORD];
	struct bsddialog_formitem fields[2];
	int focus = 0;

	memset(fields, 0, sizeof(fields));
	memset(first, 0, sizeof(first));
	memset(second, 0, sizeof(second));

	fields[0].label = "Password:";
	fields[0].ylabel = 1;
	fields[0].xlabel = 1;
	fields[0].yfield = 1;
	fields[0].xfield = 12;
	fields[0].fieldlen = 24;
	fields[0].maxvaluelen = MAX_PASSWORD - 1;
	fields[0].value = first;
	fields[0].flags = BSDDIALOG_FIELDHIDDEN;

	fields[1].label = "Confirm:";
	fields[1].ylabel = 3;
	fields[1].xlabel = 1;
	fields[1].yfield = 3;
	fields[1].xfield = 12;
	fields[1].fieldlen = 24;
	fields[1].maxvaluelen = MAX_PASSWORD - 1;
	fields[1].value = second;
	fields[1].flags = BSDDIALOG_FIELDHIDDEN;

	int ret = bsddialog_form(&conf, "New root password", 9, 50, 2, 2,
	    fields, &focus);
	if (ret != BSDDIALOG_OK)
		return NULL;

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

	// The answers are not going anywhere from here, but the buffers they
	// sat in leave memory cleaner without them. explicit_bzero(3) is not
	// in mlibc, so the clearing is done the way it would be implemented:
	// through a volatile pointer the compiler may not optimize away.
	volatile unsigned char *clear = (volatile unsigned char *)first;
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

	bsddialog_msgbox(&conf,
	    "Welcome to the Samsara installer.\n\n"
	    "This configures the running system: the root password, the\n"
	    "keyboard layout, the message of the day. The machine booted\n"
	    "with the disk mounted over /, so applying writes it to disk.\n\n"
	    "Nothing is written until you choose Apply.",
	    13, 60);

	// What has been set since the last Apply, applied as one batch.
	const char *hash = NULL;
	const char *keymap = NULL;
	const char *motd = NULL;

	for (;;) {
		int choice = -1;
		if (!main_menu(&choice))
			break;  // Esc / Cancel quits the installer.

		if (choice == 0) {
			hash = ask_password();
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
			    "  root password: %s\n"
			    "  keyboard layout: %s\n"
			    "  message of the day: %s\n",
			    hash ? "set" : "(unchanged)",
			    keymap ? keymap : "(unchanged)",
			    motd ? "set" : "(unchanged)");
			if (bsddialog_yesno(&conf, summary, 11, 50)
			    != BSDDIALOG_YES)
				continue;

			bsddialog_infobox(&conf, "Writing...", 4, 24);

			// The password line, in the format init writes and getty
			// reads: one root account whose shell is the configured
			// one, and the nobody account after it.
			if (hash) {
				char passwd[512];
				snprintf(passwd, sizeof(passwd),
				    "root:%s:0:0:root:/root:/bin/bash\n"
				    "nobody:x:65534:65534:nobody:/nonexistent:/bin/false\n",
				    hash);
				write_file("/etc/passwd", passwd);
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
