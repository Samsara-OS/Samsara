// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// TEMP curses self-check: run the real bsddialog stack exactly like the
// installer does (init, theme, backtitle, one msgbox) and mark the stream
// around each step, so the op that turns blank cells into 0x7f identifies
// itself.
#include <curses.h>
#include <unistd.h>
#include <stdio.h>
#include <stdlib.h>
#include <wchar.h>
#include <string.h>
#include <bsddialog.h>
#include <bsddialog_theme.h>

int main(void)
{
	struct bsddialog_conf conf;
	struct bsddialog_theme t;

	if (!getenv("TERM"))
		setenv("TERM", "xterm", 1);

	if (bsddialog_init() != BSDDIALOG_OK) {
		fprintf(stderr, "STAGE bsddialog_init failed: %s\n",
		    bsddialog_geterror());
		return 1;
	}
	fprintf(stderr, "STAGE init-done\n");

	bsddialog_initconf(&conf);
	conf.title = "Samsara Installer";
	conf.ascii_lines = true;
	conf.clear = true;

	bsddialog_get_theme(&t);
	fprintf(stderr, "STAGE dims LINES=%d COLS=%d stdscr=%dx%d shadow=%ux%u\n",
	    LINES, COLS, getmaxy(stdscr), getmaxx(stdscr), t.shadow.x,
	    t.shadow.y);
	t.screen.color = bsddialog_color(BSDDIALOG_CYAN, BSDDIALOG_BLUE, 0);
	t.dialog.color = bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	bsddialog_set_theme(&t);
	fprintf(stderr, "STAGE theme-done\n");

	bsddialog_backtitle(&conf, "Samsara Installer");
	fprintf(stderr, "STAGE backtitle-done\n");
	napms(800);

	{
		char text[1024];
		snprintf(text, sizeof(text),
		    "ws=48x128 curses=48x128 stdscr=48x128\n\n"
		    "Welcome to the Samsara installer.\n\n"
		    "This is a first boot on an unconfigured disk. Name the\n"
		    "account you will log in with, set its password, and set\n"
		    "the keyboard layout and message of the day. The machine\n"
		    "booted with the disk mounted over /, so applying writes\n"
		    "it to disk.\n\n"
		    "Nothing is written until you choose Apply.");
		int mret = bsddialog_msgbox(&conf, text, 15, 60);
		fprintf(stderr, "STAGE msgbox ret=%d err=%s\n", mret,
		    mret == BSDDIALOG_ERROR ? bsddialog_geterror() : "-");
	}
	fprintf(stderr, "STAGE msgbox-done\n");
	napms(400);

	bsddialog_end();
	return 0;
}
